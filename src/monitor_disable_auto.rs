//! 禁用 Monitor 路线的独立自动状态机与崩溃恢复事务。
//!
//! 本模块只拥有 Monitor devnode 和桌面显示模式；VALORANT INI 在开启和每个游戏周期
//! 开始前尽力修正配置协作字段，但不进入 journal，也不会在关闭自动模式或程序退出时恢复。

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config;
use crate::display::{self, DisplayModeSnapshot};
use crate::driver_modes::{self, DriverModeCatalog, ResolvedDriverMode};
use crate::manual_display_state;
use crate::monitor_device::{self, MonitorDeviceState};
use crate::monitor_disable_route;
use crate::process::{self, GameRegion, ProcessWatcher, ValorantProcess};
use crate::recovery::{self, JournalStore, WatchdogSpec};
use crate::settings::{MAX_MONITOR_AUTO_GUIDE_DELAY_MS, MIN_MONITOR_AUTO_GUIDE_DELAY_MS};

mod observation;
mod source;
pub use source::DisplaySource;

const JOURNAL_SCHEMA_VERSION: u32 = 2;
const JOURNAL_FILE_NAME: &str = "monitor-disable-auto-transaction.json";
const DEVICE_STATE_TIMEOUT: Duration = Duration::from_secs(3);
const PROCESS_EXIT_CHECK_INTERVAL: Duration = Duration::from_millis(100);
const GAME_WINDOW_READY_TIMEOUT: Duration = Duration::from_secs(60);
const GUIDE_WINDOW_MODE_TIMEOUT: Duration = Duration::from_secs(15);
const GAME_WINDOW_POLL_INTERVAL: Duration = Duration::from_millis(50);
const GAME_WINDOW_STABLE_SAMPLES: usize = 3;
const CONFIG_MANAGER_PROBLEM_DISABLED: u32 = 22;
static AUTO_TRANSACTION_LOCK: Mutex<()> = Mutex::new(());
const AUTO_TARGET_REQUIRED_GUIDANCE: &str = "所选自动目标已不存在或不可用。请先创建需要的拉伸分辨率，再在“可应用分辨率”列表中点击“设为目标”；1280x882 是引导分辨率";
pub const WATCHDOG_HELPER_ARG: &str = "--valstretch-monitor-auto-watchdog";
const WATCHDOG: WatchdogSpec = WatchdogSpec {
    helper_arg: WATCHDOG_HELPER_ARG,
    ready_file_prefix: "monitor-disable-auto-watchdog",
    label: "Monitor 自动恢复看门狗",
};

fn pending_recovery_failure_message(error: &anyhow::Error) -> String {
    format!(
        "上次自动拉伸没有完整恢复，因此暂时不能再次开启。\n请完全退出 VALORANT，确认每台显示器已连接并在 Windows“设置 > 系统 > 显示”中可见；若有显示器缺失，请检查线缆和电源，并在“设备管理器 > 监视器”中启用对应设备。\n如果刚升级显卡驱动且尚未重启 Windows，请先重启 Windows 完成显示拓扑重建；否则在 ValStretch 中重新开启自动模式重试恢复。若提示需要管理员权限，请以管理员身份重启 ValStretch 后再试。恢复记录已保留，请勿删除。技术原因：{}",
        format_args!("{error:#}")
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorAutoTransactionPhase {
    Prepared,
    WaitingForGameWindow,
    DisablingMonitors,
    MonitorsDisabled,
    SwitchingGuideMode,
    WaitingForGuideWindow,
    GuideModeApplied,
    WaitingForGuideDelay,
    SwitchingTargetMode,
    Active,
    Restoring,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorDisableAutoJournal {
    pub schema_version: u32,
    pub transaction_id: String,
    pub phase: MonitorAutoTransactionPhase,
    pub game_pid: u32,
    pub monitors: Vec<MonitorDeviceState>,
    pub original_display_mode: DisplayModeSnapshot,
    pub display_source: DisplaySource,
    pub guide_mode: ResolvedDriverMode,
    pub target_mode: ResolvedDriverMode,
}

#[derive(Debug, Clone)]
pub struct MonitorDisableAutoConfig {
    pub config_root_cn: PathBuf,
    pub config_root_intl: PathBuf,
    pub target_mode_id: String,
    pub guide_delay: Duration,
    pub poll_interval: Duration,
    pub modify_cfg: bool,
    pub window_mode: i32,
    pub fill: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorDisableAutoPhase {
    WaitingForGame,
    RecheckingPrerequisites,
    WaitingForGameWindow,
    DisablingMonitors,
    SwitchingGuideMode,
    WaitingForGuideWindow,
    WaitingForGuideDelay,
    SwitchingTargetMode,
    Active,
    Restoring,
    FailedForPid,
    Stopped,
}

#[derive(Debug, Clone)]
pub enum MonitorDisableAutoEvent {
    ModesPrepared(DriverModeCatalog),
    Phase {
        phase: MonitorDisableAutoPhase,
        pid: Option<u32>,
    },
    Applied {
        pid: u32,
        original: DisplayModeSnapshot,
        target: ResolvedDriverMode,
    },
    DisplayObserved {
        matches_target: bool,
        desktop: Option<DisplayModeSnapshot>,
        detail: String,
    },
    Restored {
        original: DisplayModeSnapshot,
    },
    ConfigReasserted {
        files: usize,
    },
    ConfigWarning {
        region: Option<GameRegion>,
        detail: String,
    },
    FailedForPid {
        pid: u32,
        error: String,
    },
    Fatal(String),
    Log(String),
}

pub struct MonitorDisableAuto {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MonitorDisableAuto {
    /// 完成全部开启前预检，并启动按游戏进程路径自动识别区服的独立监控线程。
    pub fn start<F>(cfg: MonitorDisableAutoConfig, callback: F) -> Result<Self>
    where
        F: Fn(MonitorDisableAutoEvent) + Send + 'static,
    {
        validate_runtime_config(&cfg)?;
        // 遗留自动 journal 不再直接阻止开启：先就地恢复（成功即删除 journal），
        // 与启动恢复共用同一恢复入口；恢复失败才拒绝开启，并保留 journal。
        if has_pending_transaction()? {
            let journal = journal_path()?;
            if !monitor_device::process_is_elevated()? {
                bail!(
                    "检测到上次自动拉伸未完成，需要先恢复显示器和原来的桌面分辨率。请以管理员身份重新启动 ValStretch；启动后会自动恢复。恢复记录已保留在 {}，请勿删除",
                    journal.display()
                );
            }
            let recovered = match restore_pending_transaction() {
                Ok(recovered) => recovered,
                Err(error) => {
                    let guidance = pending_recovery_failure_message(&error);
                    log::error!(
                        "恢复上次自动拉伸失败，恢复记录已保留在 {}: {guidance}\n详细错误链: {error:#}",
                        journal.display(),
                    );
                    bail!("{guidance}");
                }
            };
            if recovered {
                callback(MonitorDisableAutoEvent::Log(
                    "检测到上次自动拉伸未完成，已恢复显示器和原来的桌面分辨率，可以继续开启自动模式。"
                        .to_string(),
                ));
            }
        }
        let prepared = prepare_session(&cfg)?;
        let catalog = driver_modes::enumerate_primary_modes()?;
        callback(MonitorDisableAutoEvent::ModesPrepared(catalog));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || run_loop(cfg, prepared, callback, thread_stop));
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for MonitorDisableAuto {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Clone, Serialize)]
struct PreparedSession {
    guide_mode: ResolvedDriverMode,
    target_mode: ResolvedDriverMode,
    display_source: DisplaySource,
}

#[derive(Debug, Clone)]
struct ConfigWarningDetail {
    region: Option<GameRegion>,
    detail: String,
}

#[derive(Debug)]
struct ActiveCycle {
    pid: u32,
    transaction_id: String,
    original: DisplayModeSnapshot,
    config_root: Option<PathBuf>,
    region: Option<GameRegion>,
    exit_watch: ProcessExitWatch,
    observation: observation::ActiveObservation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SelectedProcessConfig {
    config_root: Option<PathBuf>,
    region: Option<GameRegion>,
    detection_detail: String,
}

fn config_warning_detail(error: &anyhow::Error, fallback: &str) -> String {
    config::format_config_error_for_user(error)
        .unwrap_or_else(|| format!("{fallback}：{}", error.root_cause()))
}

enum BeginCycleError {
    Recovered(anyhow::Error),
    RecoveryFailed(anyhow::Error),
}

fn validate_runtime_config(cfg: &MonitorDisableAutoConfig) -> Result<()> {
    if cfg.target_mode_id.is_empty() {
        bail!(AUTO_TARGET_REQUIRED_GUIDANCE);
    }
    if cfg.guide_delay < Duration::from_millis(MIN_MONITOR_AUTO_GUIDE_DELAY_MS.into())
        || cfg.guide_delay > Duration::from_millis(MAX_MONITOR_AUTO_GUIDE_DELAY_MS.into())
    {
        bail!("引导模式停留时间必须在 100..=30000ms");
    }
    if cfg.poll_interval < Duration::from_millis(50) || cfg.poll_interval > Duration::from_secs(10)
    {
        bail!("自动监控轮询间隔必须在 50..=10000ms");
    }
    if !(0..=1).contains(&cfg.window_mode) {
        bail!(
            "自动 cfg 窗口模式无效：{}，只能是 0（全屏）或 1（全屏窗口）",
            cfg.window_mode
        );
    }
    Ok(())
}

fn prepare_session(cfg: &MonitorDisableAutoConfig) -> Result<PreparedSession> {
    crate::diagnostics::checkpoint("auto_preflight", false);
    crate::diagnostics::observe(
        "auto_preflight",
        serde_json::json!({"target_mode_id":cfg.target_mode_id,"guide_delay_ms":cfg.guide_delay.as_millis(),"modify_cfg":cfg.modify_cfg}),
        || prepare_session_inner(cfg),
    )
}

fn prepare_session_inner(cfg: &MonitorDisableAutoConfig) -> Result<PreparedSession> {
    if !monitor_device::process_is_elevated()? {
        bail!("禁用 Monitor 自动路线需要管理员权限；请以管理员身份重新启动 ValStretch 后再开启自动模式");
    }
    if monitor_disable_route::load_pending_journal()?.is_some() {
        bail!("存在尚未恢复的手动 Monitor 事务。请切换到手动视图点击“启用 Monitor”完成恢复（或以管理员身份重启 ValStretch 让启动恢复完成），再开启自动模式");
    }
    if load_pending_journal()?.is_some() {
        bail!(
            "检测到未完成的自动拉伸恢复记录：{}。请关闭并重新开启自动模式以重试恢复；若反复失败，请按恢复提示确认显示器和原来的桌面分辨率后再试",
            journal_path()?.display()
        );
    }
    if manual_display_state::load_saved_original()?.is_some() {
        bail!("存在尚未恢复的手动显示模式事务。请切换到手动视图点击“恢复原始分辨率”，恢复成功后再开启自动模式");
    }
    // 先锁定用户明确选择的目标；目标缺失时不得因为创建引导模式而产生其他写操作。
    let target_mode = driver_modes::resolve_primary_mode_for_auto(&cfg.target_mode_id)
        .context(AUTO_TARGET_REQUIRED_GUIDANCE)?;
    if !driver_modes::is_monitor_auto_target_eligible(
        target_mode.display_mode.width,
        target_mode.display_mode.height,
    ) {
        bail!("1280x882 是引导分辨率，不能设为自动目标；请创建并选择其他拉伸分辨率");
    }
    let guide_mode = driver_modes::ensure_monitor_auto_guide_mode()?;
    let verified_target = driver_modes::resolve_primary_mode_for_auto(&cfg.target_mode_id)
        .context(AUTO_TARGET_REQUIRED_GUIDANCE)?;
    if target_mode != verified_target {
        bail!("创建引导模式后自动目标身份发生变化，请重新选择目标模式");
    }
    ensure_same_display_source(&guide_mode, &verified_target)?;
    let display_source = DisplaySource::capture(&verified_target.gdi_device_name)?;
    Ok(PreparedSession {
        guide_mode,
        target_mode: verified_target,
        display_source,
    })
}

fn optional_config_warning_with_targets(
    selected: &SelectedProcessConfig,
    window_mode: i32,
    fill: bool,
) -> Option<ConfigWarningDetail> {
    let Some(region) = selected.region else {
        return Some(ConfigWarningDetail {
            region: None,
            detail: format!(
                "无法从运行中的 VALORANT PID 确认区服，已跳过自动配置检查与修改。{}\n若希望自动修正 cfg，请确认使用受支持的 Riot Client/WeGame 安装布局，并在高级设置填写该区服目录；处理后关闭并重新开启自动模式重试。若网吧或云端环境隐藏进程路径且父进程也不可见，需要启动环境提供可区分的进程路径或父进程；本次 Monitor 和显示模式流程不受影响。",
                selected.detection_detail,
            ),
        });
    };
    let Some(root) = selected.config_root.as_deref() else {
        return Some(ConfigWarningDetail {
            region: Some(region),
            detail: format!(
                "未配置{}对应目录，已跳过自动配置检查与修改。{}\n请在高级设置中自动检测或浏览选择该区服的配置目录，然后关闭并重新开启自动模式重试。",
                region.name(),
                selected.detection_detail
            ),
        });
    };

    let ready = if window_mode == 1 && fill {
        ensure_region_config_ready(root, region)
    } else {
        ensure_region_config_ready_with_targets(root, region, window_mode, fill)
    };
    match ready {
        Ok(Some(_)) => None,
        Ok(None) => Some(ConfigWarningDetail {
            region: Some(region),
            detail: format!(
                "未找到{}实际使用的 GameUserSettings.ini，已跳过自动配置修改。{}\n请启动该区服 VALORANT，进入主界面保存一项游戏设置并正常退出，再重新检测目录并关闭后重新开启自动模式重试。",
                region.name(),
                selected.detection_detail
            ),
        }),
        Err(error) => {
            log::warn!(
                "自动检查或修改{}配置失败（目录 {}）: {error:#}",
                region.name(),
                root.display()
            );
            Some(ConfigWarningDetail {
                region: Some(region),
                detail: config_warning_detail(&error, "自动配置检查或修改失败"),
            })
        }
    }
}

fn ensure_region_config_ready(
    config_root: &Path,
    region: GameRegion,
) -> Result<Option<config::MonitorAutoConfigReport>> {
    let report = config::inspect_monitor_auto_config(config_root, region);
    match report.status {
        config::MonitorAutoConfigStatus::RootNotConfigured
        | config::MonitorAutoConfigStatus::EffectiveConfigNotFound => Ok(None),
        config::MonitorAutoConfigStatus::ReadFailed => {
            bail!("读取配置失败: {}", report.diagnostics.join("; "))
        }
        config::MonitorAutoConfigStatus::NonCompliant => {
            config::repair_monitor_auto_config_files(config_root, region)
                .with_context(|| format!("自动修改{}配置失败", region.name()))
                .map(Some)
        }
        config::MonitorAutoConfigStatus::Compliant => Ok(Some(report)),
    }
}

fn ensure_region_config_ready_with_targets(
    config_root: &Path,
    region: GameRegion,
    window_mode: i32,
    fill: bool,
) -> Result<Option<config::MonitorAutoConfigReport>> {
    let report =
        config::inspect_monitor_auto_config_with_targets(config_root, region, window_mode, fill);
    match report.status {
        config::MonitorAutoConfigStatus::RootNotConfigured
        | config::MonitorAutoConfigStatus::EffectiveConfigNotFound => Ok(None),
        config::MonitorAutoConfigStatus::ReadFailed => {
            bail!("读取配置失败: {}", report.diagnostics.join("; "))
        }
        config::MonitorAutoConfigStatus::NonCompliant => {
            config::repair_monitor_auto_config_files_with_targets(
                config_root,
                region,
                window_mode,
                fill,
            )
            .with_context(|| format!("自动修改{}配置失败", region.name()))
            .map(Some)
        }
        config::MonitorAutoConfigStatus::Compliant => Ok(Some(report)),
    }
}

fn recheck_session(
    cfg: &MonitorDisableAutoConfig,
    prepared: &PreparedSession,
) -> Result<PreparedSession> {
    let current_gdi_name = prepared.display_source.resolve()?;
    let guide = driver_modes::resolve_primary_mode_for_auto(&prepared.guide_mode.mode_id)?;
    let target = driver_modes::resolve_primary_mode_for_auto(&cfg.target_mode_id)?;
    validate_rechecked_session(prepared, &current_gdi_name, guide, target)
}

fn validate_rechecked_session(
    prepared: &PreparedSession,
    current_gdi_name: &str,
    guide: ResolvedDriverMode,
    target: ResolvedDriverMode,
) -> Result<PreparedSession> {
    // Only rebind the topology-local name after matching the captured physical display.
    // Stable IDs, vendor, dimensions, depth and exact refresh must remain unchanged.
    let mut expected = prepared.clone();
    expected.guide_mode.gdi_device_name = current_gdi_name.to_string();
    expected.target_mode.gdi_device_name = current_gdi_name.to_string();
    if guide != expected.guide_mode {
        bail!("1280x882 引导模式身份或所属显示器已变化，自动模式已关闭。请确认原显示器连接，刷新模式列表并重新开启自动模式重试；尚未禁用 Monitor");
    }
    if target != expected.target_mode {
        bail!("所选自动目标模式身份或所属显示器已变化，自动模式已关闭。请确认原显示器连接，刷新模式列表并重新选择目标后再开启自动模式重试；尚未禁用 Monitor");
    }
    ensure_same_display_source(&guide, &target)?;
    Ok(PreparedSession {
        guide_mode: guide,
        target_mode: target,
        display_source: prepared.display_source.clone(),
    })
}

fn ensure_same_display_source(
    guide: &ResolvedDriverMode,
    target: &ResolvedDriverMode,
) -> Result<()> {
    if !guide
        .gdi_device_name
        .eq_ignore_ascii_case(&target.gdi_device_name)
    {
        bail!(
            "引导模式属于 {}，目标模式属于 {}",
            guide.gdi_device_name,
            target.gdi_device_name
        );
    }
    Ok(())
}

fn select_process_config(
    cfg: &MonitorDisableAutoConfig,
    process: &ValorantProcess,
) -> SelectedProcessConfig {
    let region = process.region;
    let config_root = match region {
        Some(GameRegion::Cn) => process.live_root.clone().or_else(|| {
            (!cfg.config_root_cn.as_os_str().is_empty()).then(|| cfg.config_root_cn.clone())
        }),
        Some(GameRegion::Intl) => {
            (!cfg.config_root_intl.as_os_str().is_empty()).then(|| cfg.config_root_intl.clone())
        }
        None => None,
    };
    SelectedProcessConfig {
        config_root,
        region,
        detection_detail: process.region_detection.summary(),
    }
}

fn run_loop<F>(
    cfg: MonitorDisableAutoConfig,
    mut prepared: PreparedSession,
    callback: F,
    stop: Arc<AtomicBool>,
) where
    F: Fn(MonitorDisableAutoEvent),
{
    let mut watcher = match ProcessWatcher::new() {
        Ok(watcher) => watcher,
        Err(error) => {
            callback(MonitorDisableAutoEvent::Fatal(format!("{error:#}")));
            return;
        }
    };
    let mut active: Option<ActiveCycle> = None;
    let mut failed_pids = HashSet::new();
    emit_phase(&callback, MonitorDisableAutoPhase::WaitingForGame, None);

    while !stop.load(Ordering::SeqCst) {
        if let Some(cycle) = active.as_mut() {
            let mut confirmed_game_exit = false;
            let should_restore = match cycle.exit_watch.has_exited(PROCESS_EXIT_CHECK_INTERVAL) {
                Ok(exited) => {
                    confirmed_game_exit = exited;
                    exited
                }
                Err(error) => {
                    callback(MonitorDisableAutoEvent::Log(format!(
                        "等待 VALORANT PID {} 退出失败，将立即恢复: {error:#}",
                        cycle.pid
                    )));
                    true
                }
            };
            if !should_restore && !stop.load(Ordering::SeqCst) {
                if let Some(event) = cycle.observation.poll(cycle.pid, &cycle.transaction_id) {
                    callback(event);
                }
                continue;
            }

            let cycle = active.take().expect("active cycle was just checked");
            {
                let _scope = crate::diagnostics::transaction(&cycle.transaction_id);
                crate::diagnostics::record(
                    "auto_restore_trigger",
                    serde_json::json!({
                        "game_pid":cycle.pid,"confirmed_game_exit":confirmed_game_exit,"stop_requested":stop.load(Ordering::SeqCst),
                    }),
                );
            }
            emit_phase(
                &callback,
                MonitorDisableAutoPhase::Restoring,
                Some(cycle.pid),
            );
            match restore_transaction_if(&cycle.transaction_id) {
                Ok(()) => {
                    callback(MonitorDisableAutoEvent::Restored {
                        original: cycle.original,
                    });
                    if confirmed_game_exit {
                        if let (Some(config_root), Some(region)) =
                            (cycle.config_root.as_deref(), cycle.region)
                        {
                            let other_process_pid =
                                other_running_game_pid(&watcher.valorant_processes(), cycle.pid);
                            if let Some(other_process_pid) = other_process_pid {
                                callback(MonitorDisableAutoEvent::ConfigWarning {
                                    region: None,
                                    detail: format!(
                                        "VALORANT PID {} 退出时另有 PID {} 正在运行，无法确认后者是否属于同一区服；已跳过对目录 {} 的退出后配置重写，避免修改另一服的 GameUserSettings.ini。请退出全部 VALORANT，再启动目标区服并重新开启自动模式重试。",
                                        cycle.pid,
                                        other_process_pid,
                                        config_root.display()
                                    ),
                                });
                            } else {
                                let reassert_result = if cfg.window_mode == 1 && cfg.fill {
                                    reassert_monitor_auto_config_after_exit(
                                        config_root,
                                        region,
                                        &callback,
                                    )
                                } else {
                                    reassert_monitor_auto_config_after_exit_with_targets(
                                        config_root,
                                        region,
                                        cfg.window_mode,
                                        cfg.fill,
                                        &callback,
                                    )
                                };
                                if let Err(error) = reassert_result {
                                    log::warn!(
                                        "游戏退出后重新写入并检查{}配置失败（目录 {}）: {error:#}",
                                        region.name(),
                                        config_root.display()
                                    );
                                    callback(MonitorDisableAutoEvent::ConfigWarning {
                                        region: Some(region),
                                        detail: config_warning_detail(
                                            &error,
                                            "游戏退出后重新写入并检查配置失败",
                                        ),
                                    });
                                }
                            }
                        }
                    }
                    if !stop.load(Ordering::SeqCst) {
                        emit_phase(&callback, MonitorDisableAutoPhase::WaitingForGame, None);
                    }
                }
                Err(error) => {
                    let guidance = pending_recovery_failure_message(&error);
                    log::error!("自动拉伸退出时恢复失败: {guidance}\n详细错误链: {error:#}");
                    callback(MonitorDisableAutoEvent::Fatal(guidance));
                    return;
                }
            }
            continue;
        }

        let mut processes = watcher.valorant_processes();
        let previous_failed_count = failed_pids.len();
        failed_pids.retain(|pid| processes.iter().any(|process| process.pid == *pid));
        if failed_pids.len() < previous_failed_count {
            emit_phase(&callback, MonitorDisableAutoPhase::WaitingForGame, None);
        }

        if cfg.modify_cfg {
            for process in &mut processes {
                watcher.wait_for_region_evidence(process, Duration::from_millis(300));
            }
        }

        let Some(process) = process::select_process_for_monitor(
            &processes,
            &failed_pids,
            process::foreground_process_id(),
        ) else {
            sleep_responsive(cfg.poll_interval, &stop);
            continue;
        };

        let region_label = process.region.map(GameRegion::name).unwrap_or("未知区服");
        callback(MonitorDisableAutoEvent::Log(format!(
            "VALORANT PID {} 区服识别结果：{}；{}",
            process.pid,
            region_label,
            process.region_detection.summary()
        )));

        let mut selected = select_process_config(&cfg, &process);
        if !cfg.modify_cfg {
            selected.config_root = None;
        }

        emit_phase(
            &callback,
            MonitorDisableAutoPhase::RecheckingPrerequisites,
            Some(process.pid),
        );
        if cfg.modify_cfg {
            if let Some(warning) =
                optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill)
            {
                callback(MonitorDisableAutoEvent::ConfigWarning {
                    region: warning.region,
                    detail: warning.detail,
                });
            }
        }
        prepared = match recheck_session(&cfg, &prepared) {
            Ok(rechecked) => rechecked,
            Err(error) => {
                callback(MonitorDisableAutoEvent::Fatal(format!("{error:#}")));
                return;
            }
        };
        let exit_watch = match ProcessExitWatch::open(process.pid) {
            Ok(watch) => watch,
            Err(error) => {
                failed_pids.insert(process.pid);
                callback(MonitorDisableAutoEvent::FailedForPid {
                    pid: process.pid,
                    error: format!("打开进程退出句柄失败: {error:#}"),
                });
                continue;
            }
        };

        match begin_cycle(
            &process,
            &selected,
            &prepared,
            cfg.guide_delay,
            exit_watch,
            &stop,
            &callback,
        ) {
            Ok(cycle) => active = Some(cycle),
            Err(BeginCycleError::Recovered(error)) => {
                failed_pids.insert(process.pid);
                callback(MonitorDisableAutoEvent::FailedForPid {
                    pid: process.pid,
                    error: format!("{error:#}"),
                });
            }
            Err(BeginCycleError::RecoveryFailed(error)) => {
                callback(MonitorDisableAutoEvent::Fatal(format!("{error:#}")));
                return;
            }
        }
    }

    if let Some(cycle) = active {
        {
            let _scope = crate::diagnostics::transaction(&cycle.transaction_id);
            crate::diagnostics::record(
                "auto_restore_trigger",
                serde_json::json!({"reason":"auto_stopped","game_pid":cycle.pid}),
            );
        }
        emit_phase(
            &callback,
            MonitorDisableAutoPhase::Restoring,
            Some(cycle.pid),
        );
        if let Err(error) = restore_transaction_if(&cycle.transaction_id) {
            let guidance = pending_recovery_failure_message(&error);
            log::error!("停止自动拉伸时恢复失败: {guidance}\n详细错误链: {error:#}");
            callback(MonitorDisableAutoEvent::Fatal(guidance));
            return;
        }
        callback(MonitorDisableAutoEvent::Restored {
            original: cycle.original,
        });
    }
    emit_phase(&callback, MonitorDisableAutoPhase::Stopped, None);
}

fn reassert_monitor_auto_config_after_exit<F>(
    config_root: &Path,
    region: GameRegion,
    callback: &F,
) -> Result<()>
where
    F: Fn(MonitorDisableAutoEvent),
{
    reassert_monitor_auto_config_after_exit_with_targets(config_root, region, 1, true, callback)
}

fn reassert_monitor_auto_config_after_exit_with_targets<F>(
    config_root: &Path,
    region: GameRegion,
    window_mode: i32,
    fill: bool,
    callback: &F,
) -> Result<()>
where
    F: Fn(MonitorDisableAutoEvent),
{
    let report = config::repair_monitor_auto_config_files_with_targets(
        config_root,
        region,
        window_mode,
        fill,
    )
    .with_context(|| format!("重新写入并检查{}配置失败", region.name()))?;
    callback(MonitorDisableAutoEvent::ConfigReasserted {
        files: report.files.len(),
    });
    Ok(())
}

fn other_running_game_pid(processes: &[ValorantProcess], exiting_pid: u32) -> Option<u32> {
    processes
        .iter()
        .find(|process| process.pid != exiting_pid)
        .map(|process| process.pid)
}

fn begin_cycle<F>(
    process: &ValorantProcess,
    selected: &SelectedProcessConfig,
    prepared: &PreparedSession,
    guide_delay: Duration,
    exit_watch: ProcessExitWatch,
    stop: &AtomicBool,
    callback: &F,
) -> std::result::Result<ActiveCycle, BeginCycleError>
where
    F: Fn(MonitorDisableAutoEvent),
{
    let diagnostic_transaction_id = transaction_id();
    let _diagnostic_scope = crate::diagnostics::transaction(&diagnostic_transaction_id);
    crate::diagnostics::checkpoint("before_auto_apply", false);
    let source = DisplaySource::capture(&prepared.target_mode.gdi_device_name)
        .map_err(BeginCycleError::Recovered)?;
    if source != prepared.display_source {
        return Err(BeginCycleError::Recovered(anyhow!("创建自动事务前物理显示器身份已改变，尚未禁用 Monitor；请确认原显示器连接，刷新模式列表并重新开启自动模式重试")));
    }
    let original = display::get_display_mode(&prepared.target_mode.gdi_device_name)
        .map_err(BeginCycleError::Recovered)?;
    let monitors = monitor_device::enumerate_present_monitors()
        .and_then(|monitors| {
            validate_monitor_states(&monitors)?;
            ensure_all_monitors_started_for_auto(&monitors)?;
            Ok(monitors)
        })
        .map_err(BeginCycleError::Recovered)?;
    let path = journal_path().map_err(BeginCycleError::Recovered)?;
    if path.exists() {
        return Err(BeginCycleError::Recovered(anyhow!(
            "检测到未完成的自动拉伸恢复记录：{}。请关闭并重新开启自动模式以重试恢复；若反复失败，请按恢复提示确认显示器和原来的桌面分辨率后再试",
            path.display()
        )));
    }
    let mut journal = MonitorDisableAutoJournal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        transaction_id: diagnostic_transaction_id,
        phase: MonitorAutoTransactionPhase::Prepared,
        game_pid: process.pid,
        monitors,
        original_display_mode: original.clone(),
        display_source: prepared.display_source.clone(),
        guide_mode: prepared.guide_mode.clone(),
        target_mode: prepared.target_mode.clone(),
    };
    save_journal_to_path(&path, &journal).map_err(BeginCycleError::Recovered)?;
    if let Err(error) = start_recovery_watchdog(&journal) {
        let _ = fs::remove_file(&path);
        return Err(BeginCycleError::Recovered(error));
    }

    let mut ops = SystemTransactionOps;
    let apply_result = {
        let _guard = auto_transaction_guard().map_err(BeginCycleError::Recovered)?;
        let operation = crate::diagnostics::Operation::begin(
            "auto_apply",
            serde_json::json!({"journal":journal}),
        );
        let result = apply_external_state(
            &mut journal,
            &mut ops,
            guide_delay,
            || stop.load(Ordering::SeqCst) || exit_watch.has_exited(Duration::ZERO).unwrap_or(true),
            |phase, journal| {
                let ui_phase = match phase {
                    MonitorAutoTransactionPhase::WaitingForGameWindow => {
                        Some(MonitorDisableAutoPhase::WaitingForGameWindow)
                    }
                    MonitorAutoTransactionPhase::DisablingMonitors => {
                        Some(MonitorDisableAutoPhase::DisablingMonitors)
                    }
                    MonitorAutoTransactionPhase::SwitchingGuideMode => {
                        Some(MonitorDisableAutoPhase::SwitchingGuideMode)
                    }
                    MonitorAutoTransactionPhase::WaitingForGuideWindow => {
                        Some(MonitorDisableAutoPhase::WaitingForGuideWindow)
                    }
                    MonitorAutoTransactionPhase::WaitingForGuideDelay => {
                        Some(MonitorDisableAutoPhase::WaitingForGuideDelay)
                    }
                    MonitorAutoTransactionPhase::SwitchingTargetMode => {
                        Some(MonitorDisableAutoPhase::SwitchingTargetMode)
                    }
                    MonitorAutoTransactionPhase::Active => Some(MonitorDisableAutoPhase::Active),
                    _ => None,
                };
                if let Some(phase) = ui_phase {
                    emit_phase(callback, phase, Some(process.pid));
                }
                save_journal_to_path(&path, journal)?;
                if matches!(
                    phase,
                    MonitorAutoTransactionPhase::MonitorsDisabled
                        | MonitorAutoTransactionPhase::Active
                ) {
                    crate::diagnostics::display_checkpoint(
                        &format!("{phase:?}"),
                        &journal.target_mode.gdi_device_name,
                    );
                }
                Ok(())
            },
        );
        operation.finish(&result);
        result
    };

    let composition_warning = match apply_result {
        Ok(warning) => warning,
        Err(apply_error) => {
            emit_phase(
                callback,
                MonitorDisableAutoPhase::Restoring,
                Some(process.pid),
            );
            return match restore_journal_at_path(&path, &mut journal) {
                Ok(()) => Err(BeginCycleError::Recovered(apply_error)),
                Err(restore_error) => Err(BeginCycleError::RecoveryFailed(anyhow!(
                    "Monitor 自动应用失败: {apply_error:#}\n随后完整恢复也失败: {restore_error:#}"
                ))),
            };
        }
    };

    if let Some(warning) = composition_warning {
        log::warn!("{warning}");
    }

    callback(MonitorDisableAutoEvent::Applied {
        pid: process.pid,
        original: original.clone(),
        target: prepared.target_mode.clone(),
    });
    Ok(ActiveCycle {
        pid: process.pid,
        transaction_id: journal.transaction_id,
        original,
        config_root: selected.config_root.clone(),
        region: selected.region,
        exit_watch,
        observation: observation::ActiveObservation::new(prepared.target_mode.clone()),
    })
}

fn emit_phase<F>(callback: &F, phase: MonitorDisableAutoPhase, pid: Option<u32>)
where
    F: Fn(MonitorDisableAutoEvent),
{
    crate::diagnostics::record(
        "auto_phase",
        serde_json::json!({"phase":format!("{phase:?}"),"game_pid":pid}),
    );
    callback(MonitorDisableAutoEvent::Phase { phase, pid });
}

trait TransactionOps {
    fn wait_for_game_window_ready(
        &mut self,
        pid: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<()>;
    fn enumerate_present_monitors(&mut self) -> Result<Vec<MonitorDeviceState>>;
    fn disable_monitor(&mut self, instance_id: &str) -> Result<()>;
    fn enable_monitor(&mut self, instance_id: &str) -> Result<()>;
    fn apply_mode(&mut self, mode: &ResolvedDriverMode) -> Result<()>;
    fn wait_for_game_window_mode(
        &mut self,
        pid: u32,
        mode: &ResolvedDriverMode,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<Option<String>>;
    fn wait_for_guide_delay(
        &mut self,
        delay: Duration,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<()>;
    fn restore_display(
        &mut self,
        original: &DisplayModeSnapshot,
        source: &DisplaySource,
    ) -> Result<()>;
}

struct SystemTransactionOps;

impl TransactionOps for SystemTransactionOps {
    fn wait_for_game_window_ready(
        &mut self,
        pid: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        let operation = crate::diagnostics::Operation::begin(
            "wait_game_window",
            serde_json::json!({"game_pid":pid}),
        );
        let result = process::wait_for_process_window_ready(
            pid,
            GAME_WINDOW_READY_TIMEOUT,
            GAME_WINDOW_POLL_INTERVAL,
            GAME_WINDOW_STABLE_SAMPLES,
            should_abort,
        );
        operation.finish(
            &result
                .as_ref()
                .map(|value| format!("{value:?}"))
                .map_err(|error| anyhow!("{error:#}")),
        );
        result?;
        Ok(())
    }

    fn enumerate_present_monitors(&mut self) -> Result<Vec<MonitorDeviceState>> {
        monitor_device::enumerate_present_monitors()
    }

    fn disable_monitor(&mut self, instance_id: &str) -> Result<()> {
        monitor_device::disable_monitor(instance_id, DEVICE_STATE_TIMEOUT).map(|_| ())
    }

    fn enable_monitor(&mut self, instance_id: &str) -> Result<()> {
        monitor_device::enable_monitor(instance_id, DEVICE_STATE_TIMEOUT).map(|_| ())
    }

    fn apply_mode(&mut self, mode: &ResolvedDriverMode) -> Result<()> {
        display::set_display_mode_for_device(&mode.gdi_device_name, mode.display_mode).map(|_| ())
    }

    fn wait_for_game_window_mode(
        &mut self,
        pid: u32,
        mode: &ResolvedDriverMode,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<Option<String>> {
        process::wait_for_process_window_mode(
            pid,
            mode.display_mode.width,
            mode.display_mode.height,
            GUIDE_WINDOW_MODE_TIMEOUT,
            GAME_WINDOW_POLL_INTERVAL,
            GAME_WINDOW_STABLE_SAMPLES,
            should_abort,
        )?;
        let composition_warning = match process::flush_desktop_composition()? {
            process::DesktopCompositionSync::Completed => None,
            process::DesktopCompositionSync::Unavailable { detail } => Some(format!(
                "DwmFlush 在 1280x882 引导模式同步时返回 DWM_E_COMPOSITIONDISABLED (0x80263001，{detail})，但 VALORANT 窗口和桌面模式已通过精确验证，自动拉伸将继续。若本局画面未保持拉伸，请完全退出 VALORANT，确认显卡驱动和显示器连接正常后重新启动游戏"
            )),
        };
        let actual = display::get_display_mode(&mode.gdi_device_name)?;
        crate::diagnostics::record(
            "guide_window_readback",
            serde_json::json!({"game_pid":pid,"requested":mode,"actual":actual,"composition_warning":composition_warning}),
        );
        if actual.width != mode.display_mode.width
            || actual.height != mode.display_mode.height
            || actual.bits_per_pixel != mode.display_mode.bits_per_pixel
            || actual.display_frequency != mode.display_mode.display_frequency
        {
            bail!(
                "游戏窗口采用引导模式后显示模式发生变化: expected={:?}, actual={actual:?}",
                mode.display_mode
            );
        }
        Ok(composition_warning)
    }

    fn wait_for_guide_delay(
        &mut self,
        delay: Duration,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        let started = Instant::now();
        loop {
            if should_abort() {
                bail!("游戏已退出或自动模式正在关闭，取消引导模式停留");
            }
            let remaining = delay.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Ok(());
            }
            thread::sleep(remaining.min(GAME_WINDOW_POLL_INTERVAL));
        }
    }

    fn restore_display(
        &mut self,
        original: &DisplayModeSnapshot,
        source: &DisplaySource,
    ) -> Result<()> {
        let current_gdi_name = source.resolve()?;
        if !current_gdi_name.eq_ignore_ascii_case(&original.gdi_device_name) {
            log::info!(
                "恢复自动事务时按物理显示器路径重新映射 GDI 编号: {} -> {}",
                original.gdi_device_name,
                current_gdi_name
            );
        }
        let mut current_snapshot = original.clone();
        current_snapshot.gdi_device_name = current_gdi_name;
        display::restore_display_mode(&current_snapshot)
    }
}

fn apply_external_state<O, A, P>(
    journal: &mut MonitorDisableAutoJournal,
    ops: &mut O,
    guide_delay: Duration,
    mut should_abort: A,
    mut persist_phase: P,
) -> Result<Option<String>>
where
    O: TransactionOps,
    A: FnMut() -> bool,
    P: FnMut(MonitorAutoTransactionPhase, &MonitorDisableAutoJournal) -> Result<()>,
{
    set_phase(
        journal,
        MonitorAutoTransactionPhase::WaitingForGameWindow,
        &mut persist_phase,
    )?;
    ops.wait_for_game_window_ready(journal.game_pid, &mut should_abort)
        .context("等待 VALORANT 游戏窗口就绪失败")?;

    if journal.monitors.iter().any(|monitor| monitor.started) {
        set_phase(
            journal,
            MonitorAutoTransactionPhase::DisablingMonitors,
            &mut persist_phase,
        )?;
        for monitor in journal.monitors.iter().filter(|monitor| monitor.started) {
            if should_abort() {
                bail!("游戏已退出或自动模式正在关闭，取消 Monitor 禁用");
            }
            ops.disable_monitor(&monitor.instance_id)
                .with_context(|| format!("禁用 Monitor {} 失败", monitor.instance_id))?;
        }
        set_phase(
            journal,
            MonitorAutoTransactionPhase::MonitorsDisabled,
            &mut persist_phase,
        )?;
    }

    if should_abort() {
        bail!("游戏已退出或自动模式正在关闭，取消引导模式切换");
    }
    set_phase(
        journal,
        MonitorAutoTransactionPhase::SwitchingGuideMode,
        &mut persist_phase,
    )?;
    ops.apply_mode(&journal.guide_mode)
        .context("切换并验证 1280x882 引导模式失败")?;
    set_phase(
        journal,
        MonitorAutoTransactionPhase::WaitingForGuideWindow,
        &mut persist_phase,
    )?;
    let composition_warning = ops
        .wait_for_game_window_mode(journal.game_pid, &journal.guide_mode, &mut should_abort)
        .context("等待 VALORANT 窗口采用 1280x882 引导模式失败")?;
    set_phase(
        journal,
        MonitorAutoTransactionPhase::GuideModeApplied,
        &mut persist_phase,
    )?;
    set_phase(
        journal,
        MonitorAutoTransactionPhase::WaitingForGuideDelay,
        &mut persist_phase,
    )?;
    ops.wait_for_guide_delay(guide_delay, &mut should_abort)
        .context("等待 1280x882 引导模式停留时间失败")?;

    if should_abort() {
        bail!("游戏已退出或自动模式正在关闭，取消目标模式切换");
    }
    set_phase(
        journal,
        MonitorAutoTransactionPhase::SwitchingTargetMode,
        &mut persist_phase,
    )?;
    ops.apply_mode(&journal.target_mode)
        .context("切换并验证自动目标模式失败")?;
    set_phase(
        journal,
        MonitorAutoTransactionPhase::Active,
        &mut persist_phase,
    )?;
    Ok(composition_warning)
}

fn set_phase<P>(
    journal: &mut MonitorDisableAutoJournal,
    phase: MonitorAutoTransactionPhase,
    persist: &mut P,
) -> Result<()>
where
    P: FnMut(MonitorAutoTransactionPhase, &MonitorDisableAutoJournal) -> Result<()>,
{
    journal.phase = phase;
    crate::diagnostics::record(
        "auto_transaction_phase",
        serde_json::json!({"phase":phase,"game_pid":journal.game_pid}),
    );
    persist(phase, journal)
}

fn restore_external_state<O: TransactionOps>(
    journal: &MonitorDisableAutoJournal,
    ops: &mut O,
) -> Vec<String> {
    let mut errors = Vec::new();
    match ops.enumerate_present_monitors() {
        Ok(present) => errors.extend(monitor_device::restore_original_monitor_states(
            &journal.monitors,
            &present,
            |instance_id| ops.enable_monitor(instance_id),
        )),
        Err(error) => errors.push(format!("读取当前已连接的显示器列表失败: {error:#}")),
    }

    // Monitor 恢复无论成功与否，始终继续尝试完整桌面模式恢复。
    if let Err(error) = ops.restore_display(&journal.original_display_mode, &journal.display_source)
    {
        errors.push(format!("无法恢复原来的桌面分辨率: {error:#}"));
    }
    errors
}

fn validate_monitor_states(monitors: &[MonitorDeviceState]) -> Result<()> {
    if monitors.is_empty() {
        bail!("设备管理器中没有 present Monitor");
    }
    let mut seen = HashSet::with_capacity(monitors.len());
    for monitor in monitors {
        if !seen.insert(monitor.instance_id.to_ascii_uppercase()) {
            bail!("Monitor 列表包含重复 instance ID: {}", monitor.instance_id);
        }
    }
    Ok(())
}

fn ensure_all_monitors_started_for_auto(monitors: &[MonitorDeviceState]) -> Result<()> {
    if let Some(monitor) = monitors
        .iter()
        .find(|monitor| monitor.started && !monitor.disableable)
    {
        bail!(
            "Monitor {} 未报告 DN_DISABLEABLE，无法由自动模式安全停用。请在设备管理器确认该设备状态正常后，刷新显示器状态并重新开启自动模式",
            monitor.instance_id
        );
    }
    let stopped = monitors.iter().filter(|monitor| !monitor.started).count();
    if stopped == 0 {
        return Ok(());
    }
    let disabled = monitors
        .iter()
        .filter(|monitor| {
            !monitor.started && monitor.problem_code == CONFIG_MANAGER_PROBLEM_DISABLED
        })
        .count();
    bail!(
        "检测到 {stopped} 个 Monitor 未启动（其中 {disabled} 个已在设备管理器中被禁用）。Monitor 自动模式会自行禁用并恢复监视器，请不要在设备管理器中手动禁用监视器；请先重新启用全部 Monitor，确认设备恢复正常后，完全退出 VALORANT 并重新启动游戏"
    )
}

pub fn journal_path() -> Result<PathBuf> {
    crate::app_paths::file(JOURNAL_FILE_NAME)
}

pub fn has_pending_transaction() -> Result<bool> {
    Ok(journal_path()?.exists())
}

pub fn load_pending_journal() -> Result<Option<MonitorDisableAutoJournal>> {
    load_journal_from_path(&journal_path()?)
}

pub fn restore_pending_transaction() -> Result<bool> {
    let path = journal_path()?;
    let Some(mut journal) = load_journal_from_path(&path)? else {
        return Ok(false);
    };
    restore_journal_at_path(&path, &mut journal)?;
    Ok(true)
}

/// 面板操作只改变当前状态；自动事务结束时始终恢复不可变的原始快照。
pub fn set_monitor_enabled_during_auto(
    instance_id: &str,
    enabled: bool,
) -> Result<Vec<MonitorDeviceState>> {
    if !monitor_device::process_is_elevated()? {
        bail!("自动模式中的 Monitor 操作需要管理员权限；请以管理员身份重新启动 ValStretch 后再试");
    }
    let _guard = auto_transaction_guard()?;
    let path = journal_path()?;
    let journal =
        load_journal_from_path(&path)?.context("Monitor 自动事务已结束；请刷新显示器状态后重试")?;
    if journal.phase != MonitorAutoTransactionPhase::Active {
        bail!(
            "Monitor 自动事务当前处于 {:?} 阶段，暂不能手动切换；请等待自动模式进入运行状态后重试",
            journal.phase
        );
    }
    journal
        .monitors
        .iter()
        .find(|monitor| monitor.instance_id.eq_ignore_ascii_case(instance_id))
        .with_context(|| {
            format!("Monitor {instance_id} 不在自动事务快照中；请刷新显示器状态后重试")
        })?;
    let current = monitor_device::enumerate_present_monitors()?
        .into_iter()
        .find(|monitor| monitor.instance_id.eq_ignore_ascii_case(instance_id))
        .with_context(|| {
            format!("Monitor {instance_id} 已不在 present 设备列表中；请刷新显示器状态后重试")
        })?;
    let _scope = crate::diagnostics::transaction(&journal.transaction_id);
    crate::diagnostics::observe(
        "auto_monitor_manual_change",
        serde_json::json!({"instance_id":instance_id,"enabled":enabled,"original_monitors":journal.monitors}),
        || {
            if current.started != enabled {
                if enabled {
                    monitor_device::enable_monitor(instance_id, DEVICE_STATE_TIMEOUT)?;
                } else {
                    monitor_device::disable_monitor(instance_id, DEVICE_STATE_TIMEOUT)?;
                }
            }
            monitor_device::enumerate_present_monitors()
        },
    ).with_context(|| format!("设置 Monitor {instance_id} 当前状态失败；原恢复快照已保留。请刷新设备状态并按底层错误处理后重试，退出自动模式时仍会恢复原状态"))
}

pub fn run_recovery_watchdog(parent_pid: u32, transaction_id: &str) -> Result<()> {
    let path = journal_path()?;
    recovery::run_watchdog(parent_pid, &path, transaction_id, WATCHDOG, || {
        restore_transaction_if(transaction_id)
    })
}

fn restore_transaction_if(transaction_id: &str) -> Result<()> {
    let path = journal_path()?;
    let mut journal = load_journal_from_path(&path)?.context("Monitor 自动 journal 已丢失")?;
    if journal.transaction_id != transaction_id {
        bail!(
            "Monitor 自动事务 ID 不匹配: expected {transaction_id}, actual {}",
            journal.transaction_id
        );
    }
    restore_journal_at_path(&path, &mut journal)
}

fn restore_journal_at_path(path: &Path, journal: &mut MonitorDisableAutoJournal) -> Result<()> {
    let _diagnostic_scope = crate::diagnostics::transaction(&journal.transaction_id);
    let operation = crate::diagnostics::Operation::begin(
        "auto_restore_verified",
        serde_json::json!({"journal":journal}),
    );
    let result = restore_journal_inner(path, journal);
    operation.finish(&result);
    crate::diagnostics::checkpoint("after_auto_restore", result.is_ok());
    result
}

fn restore_journal_inner(path: &Path, journal: &mut MonitorDisableAutoJournal) -> Result<()> {
    let _guard = auto_transaction_guard()?;
    if let Some(current) = load_journal_from_path(path)? {
        if current.transaction_id != journal.transaction_id {
            bail!(
                "Monitor 自动事务 ID 在恢复前发生变化: expected {}, actual {}",
                journal.transaction_id,
                current.transaction_id
            );
        }
        *journal = current;
    }
    let mut errors = Vec::new();
    journal.phase = MonitorAutoTransactionPhase::Restoring;
    if let Err(error) = save_journal_to_path(path, journal) {
        errors.push(format!("写入 restoring journal 失败: {error:#}"));
    }

    let mut ops = SystemTransactionOps;
    errors.extend(restore_external_state(journal, &mut ops));
    if errors.is_empty() {
        JournalStore::new(path, "Monitor 自动 journal").remove()?;
        Ok(())
    } else {
        bail!(errors.join("\n"))
    }
}

fn auto_transaction_guard() -> Result<MutexGuard<'static, ()>> {
    AUTO_TRANSACTION_LOCK
        .lock()
        .map_err(|_| anyhow!("Monitor 自动事务锁损坏；请重启 ValStretch 后重试"))
}

fn validate_journal(journal: &MonitorDisableAutoJournal) -> Result<()> {
    if journal.schema_version != JOURNAL_SCHEMA_VERSION {
        bail!(
            "Monitor 自动 journal schema 不兼容: expected {}, actual {}",
            JOURNAL_SCHEMA_VERSION,
            journal.schema_version
        );
    }
    if !recovery::valid_transaction_id(&journal.transaction_id) {
        bail!("Monitor 自动 journal 事务 ID 无效");
    }
    if journal.game_pid == 0 {
        bail!("Monitor 自动 journal game_pid 不能为 0");
    }
    validate_monitor_states(&journal.monitors)?;
    if let Some(monitor) = journal.monitors.iter().find(|monitor| !monitor.started) {
        bail!("自动恢复记录把 Monitor {} 的原始状态记为未启动（problem={}），与自动事务的开始条件冲突；启用设备不能修正这份快照。请保留恢复记录和诊断报告，联系开发者核对原始状态后重试，请勿删除或自行改写记录", monitor.instance_id, monitor.problem_code);
    }
    journal.display_source.validate()?;
    if !journal.monitors.iter().any(|monitor| {
        monitor
            .instance_id
            .eq_ignore_ascii_case(&journal.display_source.monitor_instance_id)
    }) {
        bail!("原桌面显示源不在事务的 Monitor 快照中；请保留恢复记录和诊断报告，联系开发者核对原显示器，不能安全自动恢复");
    }
    journal.original_display_mode.validate()?;
    ensure_same_display_source(&journal.guide_mode, &journal.target_mode)?;
    if !journal
        .original_display_mode
        .gdi_device_name
        .eq_ignore_ascii_case(&journal.target_mode.gdi_device_name)
    {
        bail!("原始显示快照与目标模式不属于同一 GDI 显示源");
    }
    if journal.guide_mode.display_mode.width != driver_modes::MONITOR_AUTO_GUIDE_WIDTH
        || journal.guide_mode.display_mode.height != driver_modes::MONITOR_AUTO_GUIDE_HEIGHT
    {
        bail!("Monitor 自动 journal 引导模式不是 1280x882");
    }
    Ok(())
}

fn load_journal_from_path(path: &Path) -> Result<Option<MonitorDisableAutoJournal>> {
    JournalStore::new(path, "Monitor 自动 journal").load(validate_journal).with_context(|| {
        format!("无法加载完整的自动恢复记录 {}。本版本要求包含物理显示源身份的 schema 2，不能补齐或迁移旧记录；请保留该文件和诊断报告。旧记录请先用生成记录的版本正常恢复后再升级；若旧版也无法恢复，需联系开发者核对原显示器及桌面模式后处理，请勿直接删除记录", path.display())
    })
}

fn save_journal_to_path(path: &Path, journal: &MonitorDisableAutoJournal) -> Result<()> {
    JournalStore::new(path, "Monitor 自动 journal").save(journal, validate_journal)
}

fn transaction_id() -> String {
    recovery::transaction_id()
}

fn start_recovery_watchdog(journal: &MonitorDisableAutoJournal) -> Result<()> {
    recovery::start_watchdog(&journal_path()?, &journal.transaction_id, WATCHDOG)
}

#[cfg(windows)]
#[derive(Debug)]
struct ProcessExitWatch {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl ProcessExitWatch {
    fn open(pid: u32) -> Result<Self> {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
        Ok(Self {
            handle: unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }?,
        })
    }

    fn has_exited(&self, timeout: Duration) -> Result<bool> {
        use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::WaitForSingleObject;

        let millis = timeout.as_millis().min(u128::from(u32::MAX)) as u32;
        let result = unsafe { WaitForSingleObject(self.handle, millis) };
        if result == WAIT_OBJECT_0 {
            Ok(true)
        } else if result == WAIT_TIMEOUT {
            Ok(false)
        } else if result == WAIT_FAILED {
            Err(windows::core::Error::from_thread().into())
        } else {
            bail!("WaitForSingleObject 返回未知状态 {}", result.0)
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessExitWatch {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
#[derive(Debug)]
struct ProcessExitWatch;

#[cfg(not(windows))]
impl ProcessExitWatch {
    fn open(pid: u32) -> Result<Self> {
        bail!("进程退出监控仅支持 Windows (pid {pid})")
    }

    fn has_exited(&self, _timeout: Duration) -> Result<bool> {
        unreachable!("non-Windows ProcessExitWatch cannot be opened")
    }
}

fn sleep_responsive(total: Duration, stop: &AtomicBool) {
    let step = Duration::from_millis(100);
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::SeqCst) {
        let sleep = step.min(total - waited);
        thread::sleep(sleep);
        waited += sleep;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::AvailableDisplayMode;
    use crate::driver_modes::GpuVendor;
    use crate::process::{
        RegionDetection, RegionEvidence, RegionEvidenceConfidence, RegionEvidenceSource,
    };

    fn write_non_compliant_intl_config(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "valstretch_{tag}_{}_{}",
            std::process::id(),
            transaction_id()
        ));
        let ini_dir = config::config_dir(&root).join("WindowsClient");
        std::fs::create_dir_all(&ini_dir).unwrap();
        let ini = ini_dir.join("GameUserSettings.ini");
        std::fs::write(
            &ini,
            "[/Script/ShooterGame.ShooterGameUserSettings]\n\
bShouldLetterbox=True\n\
bLastConfirmedShouldLetterbox=True\n\
FullscreenMode=0\n",
        )
        .unwrap();
        (root, ini)
    }

    fn make_test_file_writable(path: &std::path::Path) {
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(permissions.mode() | 0o200);
        }
        #[cfg(not(unix))]
        {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
        }
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[test]
    fn pending_recovery_failure_message_keeps_the_cause_and_gives_plain_recovery_steps() {
        let error = anyhow!("Windows 未返回显示模式（EnumDisplaySettingsW 返回 FALSE）");
        let message = pending_recovery_failure_message(&error);

        assert!(message.contains("上次自动拉伸没有完整恢复"));
        assert!(message.contains("完全退出 VALORANT"));
        assert!(message.contains("设置 > 系统 > 显示"));
        assert!(message.contains("设备管理器 > 监视器"));
        assert!(message.contains("重启 Windows 完成显示拓扑重建"));
        assert!(message.contains("重新开启自动模式重试恢复"));
        assert!(message.contains("恢复记录已保留，请勿删除"));
        assert!(message.contains("Windows 未返回显示模式"));
    }

    fn resolved(id: &str, width: u32, height: u32) -> ResolvedDriverMode {
        ResolvedDriverMode {
            mode_id: id.to_string(),
            vendor: GpuVendor::Nvidia,
            gdi_device_name: r"\\.\DISPLAY1".to_string(),
            display_mode: AvailableDisplayMode {
                width,
                height,
                bits_per_pixel: 32,
                display_frequency: 240,
            },
            refresh_numerator: 240,
            refresh_denominator: 1,
        }
    }

    pub(super) fn sample_journal() -> MonitorDisableAutoJournal {
        MonitorDisableAutoJournal {
            schema_version: JOURNAL_SCHEMA_VERSION,
            transaction_id: transaction_id(),
            phase: MonitorAutoTransactionPhase::Prepared,
            game_pid: 42,
            monitors: vec![
                MonitorDeviceState {
                    instance_id: "MONITOR-A".to_string(),
                    devnode_status: 1,
                    problem_code: 0,
                    started: true,
                    disableable: true,
                },
                MonitorDeviceState {
                    instance_id: "MONITOR-B".to_string(),
                    devnode_status: 1,
                    problem_code: 0,
                    started: true,
                    disableable: true,
                },
            ],
            original_display_mode: DisplayModeSnapshot {
                gdi_device_name: r"\\.\DISPLAY1".to_string(),
                width: 2560,
                height: 1440,
                bits_per_pixel: 32,
                display_frequency: 240,
                display_flags: 0,
                orientation: 0,
                fixed_output: 0,
                position_x: 0,
                position_y: 0,
            },
            display_source: sample_source(),
            guide_mode: resolved("guide", 1280, 882),
            target_mode: resolved("target", 1440, 1080),
        }
    }

    fn sample_source() -> DisplaySource {
        DisplaySource {
            monitor_device_path: "physical-monitor-a".into(),
            monitor_instance_id: "MONITOR-A".into(),
        }
    }

    #[test]
    fn rechecked_session_follows_verified_physical_display_across_repeated_cycles() {
        let mut prepared = PreparedSession {
            guide_mode: resolved("guide", 1280, 882),
            target_mode: resolved("target", 1440, 1080),
            display_source: sample_source(),
        };
        for current_gdi in [r"\\.\DISPLAY29", r"\\.\DISPLAY1", r"\\.\DISPLAY3"] {
            let mut guide = prepared.guide_mode.clone();
            let mut target = prepared.target_mode.clone();
            guide.gdi_device_name = current_gdi.to_string();
            target.gdi_device_name = current_gdi.to_string();
            prepared = validate_rechecked_session(&prepared, current_gdi, guide, target).unwrap();
            assert_eq!(prepared.guide_mode.gdi_device_name, current_gdi);
            assert_eq!(prepared.target_mode.gdi_device_name, current_gdi);
        }
    }

    #[test]
    fn rechecked_session_rejects_changed_mode_or_a_different_primary_display() {
        let prepared = PreparedSession {
            guide_mode: resolved("guide", 1280, 882),
            target_mode: resolved("target", 1440, 1080),
            display_source: sample_source(),
        };
        let current_gdi = r"\\.\DISPLAY2";
        let mut guide = prepared.guide_mode.clone();
        let mut target = prepared.target_mode.clone();
        guide.gdi_device_name = current_gdi.to_string();
        target.gdi_device_name = current_gdi.to_string();
        for field in [
            "mode_id",
            "width",
            "depth",
            "frequency",
            "refresh",
            "vendor",
            "display",
        ] {
            let mut changed = target.clone();
            match field {
                "mode_id" => changed.mode_id = "different-target".to_string(),
                "width" => changed.display_mode.width = 1280,
                "depth" => changed.display_mode.bits_per_pixel = 16,
                "frequency" => changed.display_mode.display_frequency = 144,
                "refresh" => changed.refresh_numerator = 239,
                "vendor" => changed.vendor = GpuVendor::Amd,
                "display" => changed.gdi_device_name = prepared.target_mode.gdi_device_name.clone(),
                _ => unreachable!(),
            }
            assert!(
                validate_rechecked_session(&prepared, current_gdi, guide.clone(), changed).is_err(),
                "{field}"
            );
        }
        assert!(validate_rechecked_session(
            &prepared,
            current_gdi,
            prepared.guide_mode.clone(),
            prepared.target_mode.clone(),
        )
        .is_err());
    }

    #[test]
    fn enabling_auto_repairs_a_detected_non_compliant_config() {
        let (root, ini) = write_non_compliant_intl_config("auto_enable_repair");
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: PathBuf::new(),
            config_root_intl: root.clone(),
            target_mode_id: "target".to_string(),
            guide_delay: Duration::from_secs(1),
            poll_interval: Duration::from_millis(500),
            modify_cfg: true,
            window_mode: 1,
            fill: true,
        };

        let process = ValorantProcess {
            pid: 1,
            exe: None,
            live_root: Some(root.clone()),
            region: Some(GameRegion::Intl),
            region_detection: RegionDetection::default(),
        };
        let selected = select_process_config(&cfg, &process);
        assert!(
            optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill).is_none()
        );

        let report = config::inspect_monitor_auto_config(&root, GameRegion::Intl);
        assert!(report.is_compliant());
        let repaired = std::fs::read_to_string(&ini).unwrap();
        assert!(repaired.contains("bShouldLetterbox=False"));
        assert!(repaired.contains("bLastConfirmedShouldLetterbox=False"));
        assert!(repaired.contains("FullscreenMode=1"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn enabling_auto_reports_the_read_only_config_path() {
        let (root, ini) = write_non_compliant_intl_config("auto_enable_read_only");
        let mut permissions = std::fs::metadata(&ini).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&ini, permissions).unwrap();
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: PathBuf::new(),
            config_root_intl: root.clone(),
            target_mode_id: "target".to_string(),
            guide_delay: Duration::from_secs(1),
            poll_interval: Duration::from_millis(500),
            modify_cfg: true,
            window_mode: 1,
            fill: true,
        };

        let process = ValorantProcess {
            pid: 1,
            exe: None,
            live_root: Some(root.clone()),
            region: Some(GameRegion::Intl),
            region_detection: RegionDetection::default(),
        };
        let selected = select_process_config(&cfg, &process);
        let warnings = optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill)
            .into_iter()
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), 1);
        assert!(!warnings[0].detail.contains("自动配置检查或修改失败"));
        assert!(warnings[0].detail.starts_with("需要处理：\n- 配置文件："));
        assert!(warnings[0]
            .detail
            .contains("\n原因：配置文件带有“只读”属性。"));
        assert!(warnings[0].detail.contains("\n处理步骤："));
        assert!(warnings[0].detail.contains("\n技术详情："));
        assert!(warnings[0].detail.contains(&ini.display().to_string()));

        make_test_file_writable(&ini);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_bound_config_is_a_warning_and_does_not_block_auto() {
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: PathBuf::new(),
            config_root_intl: PathBuf::new(),
            target_mode_id: "target".to_string(),
            guide_delay: Duration::from_secs(1),
            poll_interval: Duration::from_millis(250),
            modify_cfg: true,
            window_mode: 1,
            fill: true,
        };

        validate_runtime_config(&cfg).unwrap();
        let process = ValorantProcess {
            pid: 1,
            exe: None,
            live_root: None,
            region: None,
            region_detection: RegionDetection::default(),
        };
        let selected = select_process_config(&cfg, &process);
        let warnings = optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill)
            .into_iter()
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].region, None);
        assert!(warnings[0]
            .detail
            .contains("无法从运行中的 VALORANT PID 确认区服"));
    }

    #[test]
    fn dual_configured_roots_never_replace_missing_or_conflicting_process_evidence() {
        let base = std::env::temp_dir().join(format!(
            "valstretch_dual_region_roots_{}_{}",
            std::process::id(),
            transaction_id()
        ));
        let cn_root = base.join("configured-cn");
        let intl_root = base.join("configured-intl");
        std::fs::create_dir_all(&cn_root).unwrap();
        std::fs::create_dir_all(&intl_root).unwrap();
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: cn_root.clone(),
            config_root_intl: intl_root.clone(),
            target_mode_id: "target".to_string(),
            guide_delay: Duration::from_secs(1),
            poll_interval: Duration::from_millis(250),
            modify_cfg: true,
            window_mode: 1,
            fill: true,
        };
        let cn_live_root = PathBuf::from(r"F:\ACLOS\Tencent Games\VALORANT\live");
        let intl_live_root = PathBuf::from(r"F:\Riot Games\VALORANT\live");
        let cn_process = ValorantProcess {
            pid: 10,
            exe: None,
            live_root: Some(cn_live_root.clone()),
            region: Some(GameRegion::Cn),
            region_detection: RegionDetection::default(),
        };
        let intl_process = ValorantProcess {
            pid: 20,
            exe: None,
            live_root: Some(intl_live_root),
            region: Some(GameRegion::Intl),
            region_detection: RegionDetection::default(),
        };

        assert_eq!(
            select_process_config(&cfg, &cn_process).config_root,
            Some(cn_live_root)
        );
        assert_eq!(
            select_process_config(&cfg, &intl_process).config_root,
            Some(intl_root.clone())
        );

        let multi_pid_process = process::select_process_for_monitor(
            &[cn_process.clone(), intl_process.clone()],
            &HashSet::new(),
            None,
        )
        .unwrap();
        assert_eq!(multi_pid_process.region, None);
        let multi_pid_config = select_process_config(&cfg, &multi_pid_process);
        assert_eq!(multi_pid_config.config_root, None);
        assert!(multi_pid_config
            .detection_detail
            .contains("多个 VALORANT PID"));

        let unknown_process = ValorantProcess {
            pid: 30,
            exe: None,
            live_root: Some(PathBuf::from(r"F:\ACLOS\Tencent Games\VALORANT\live")),
            region: None,
            region_detection: RegionDetection::default(),
        };
        let unknown = select_process_config(&cfg, &unknown_process);
        assert_eq!(unknown.config_root, None);
        assert!(
            optional_config_warning_with_targets(&unknown, cfg.window_mode, cfg.fill).is_some()
        );

        let conflict_process = ValorantProcess {
            pid: 40,
            exe: None,
            live_root: Some(PathBuf::from(r"F:\Riot Games\VALORANT\live")),
            region: None,
            region_detection: RegionDetection {
                evidence: vec![
                    RegionEvidence {
                        region: GameRegion::Cn,
                        source: RegionEvidenceSource::ParentProcess,
                        confidence: RegionEvidenceConfidence::High,
                        detail: "WeGame 祖先进程".to_string(),
                    },
                    RegionEvidence {
                        region: GameRegion::Intl,
                        source: RegionEvidenceSource::ProcessPath,
                        confidence: RegionEvidenceConfidence::High,
                        detail: "Riot Games 进程路径".to_string(),
                    },
                ],
                conflict: true,
                ..RegionDetection::default()
            },
        };
        let conflict = select_process_config(&cfg, &conflict_process);
        assert_eq!(conflict.config_root, None);
        assert_eq!(conflict.region, None);
        assert!(
            optional_config_warning_with_targets(&conflict, cfg.window_mode, cfg.fill).is_some()
        );

        assert!(cn_root.is_dir());
        assert!(intl_root.is_dir());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn config_reassertion_waits_until_other_valorant_pids_exit() {
        let processes = [
            ValorantProcess {
                pid: 10,
                exe: None,
                live_root: None,
                region: Some(GameRegion::Cn),
                region_detection: RegionDetection::default(),
            },
            ValorantProcess {
                pid: 20,
                exe: None,
                live_root: None,
                region: Some(GameRegion::Intl),
                region_detection: RegionDetection::default(),
            },
        ];

        assert_eq!(other_running_game_pid(&processes, 10), Some(20));
        assert_eq!(other_running_game_pid(&processes[..1], 10), None);
    }

    #[test]
    fn disabled_cfg_modification_skips_all_config_checks() {
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: PathBuf::from("missing-cn-root"),
            config_root_intl: PathBuf::from("missing-intl-root"),
            target_mode_id: "target".to_string(),
            guide_delay: Duration::from_secs(1),
            poll_interval: Duration::from_millis(250),
            modify_cfg: false,
            window_mode: 0,
            fill: false,
        };

        validate_runtime_config(&cfg).unwrap();
    }

    #[derive(Default)]
    struct FakeOps {
        calls: Vec<String>,
        stopped: HashSet<String>,
        not_present: HashSet<String>,
        fail_enumerate_monitors: bool,
        fail_window_ready: bool,
        fail_window_mode: bool,
        composition_warning: Option<String>,
        fail_disable: Option<String>,
        fail_apply_id: Option<String>,
        fail_enable: Option<String>,
        fail_restore: bool,
        restored_source: Option<DisplaySource>,
    }

    impl TransactionOps for FakeOps {
        fn wait_for_game_window_ready(
            &mut self,
            _pid: u32,
            should_abort: &mut dyn FnMut() -> bool,
        ) -> Result<()> {
            self.calls.push("wait-window-ready".to_string());
            if should_abort() {
                bail!("injected abort while waiting for window");
            }
            if self.fail_window_ready {
                bail!("injected window ready failure");
            }
            Ok(())
        }

        fn enumerate_present_monitors(&mut self) -> Result<Vec<MonitorDeviceState>> {
            self.calls.push("enumerate-monitors".to_string());
            if self.fail_enumerate_monitors {
                bail!("injected monitor enumeration failure");
            }
            Ok(["MONITOR-A", "MONITOR-B"]
                .into_iter()
                .filter(|instance_id| !self.not_present.contains(*instance_id))
                .map(|instance_id| {
                    let started = !self.stopped.contains(instance_id);
                    MonitorDeviceState {
                        instance_id: instance_id.to_string(),
                        devnode_status: u32::from(started),
                        problem_code: 0,
                        started,
                        disableable: started,
                    }
                })
                .collect())
        }

        fn disable_monitor(&mut self, instance_id: &str) -> Result<()> {
            self.calls.push(format!("disable:{instance_id}"));
            if self.fail_disable.as_deref() == Some(instance_id) {
                bail!("injected disable failure");
            }
            self.stopped.insert(instance_id.to_string());
            Ok(())
        }

        fn enable_monitor(&mut self, instance_id: &str) -> Result<()> {
            self.calls.push(format!("enable:{instance_id}"));
            if self.fail_enable.as_deref() == Some(instance_id) {
                bail!("injected enable failure");
            }
            self.stopped.remove(instance_id);
            Ok(())
        }

        fn apply_mode(&mut self, mode: &ResolvedDriverMode) -> Result<()> {
            self.calls.push(format!("mode:{}", mode.mode_id));
            if self.fail_apply_id.as_deref() == Some(mode.mode_id.as_str()) {
                bail!("injected mode failure");
            }
            Ok(())
        }

        fn wait_for_game_window_mode(
            &mut self,
            _pid: u32,
            mode: &ResolvedDriverMode,
            should_abort: &mut dyn FnMut() -> bool,
        ) -> Result<Option<String>> {
            self.calls.push(format!(
                "wait-window-mode:{}x{}",
                mode.display_mode.width, mode.display_mode.height
            ));
            if should_abort() {
                bail!("injected abort while waiting for window mode");
            }
            if self.fail_window_mode {
                bail!("injected window mode failure");
            }
            Ok(self.composition_warning.clone())
        }

        fn wait_for_guide_delay(
            &mut self,
            delay: Duration,
            should_abort: &mut dyn FnMut() -> bool,
        ) -> Result<()> {
            self.calls
                .push(format!("wait-guide-delay:{}ms", delay.as_millis()));
            if should_abort() {
                bail!("injected abort while waiting for guide delay");
            }
            Ok(())
        }

        fn restore_display(
            &mut self,
            _original: &DisplayModeSnapshot,
            source: &DisplaySource,
        ) -> Result<()> {
            self.calls.push("restore-display".to_string());
            self.restored_source = Some(source.clone());
            if self.fail_restore {
                bail!("injected display restore failure");
            }
            Ok(())
        }
    }

    #[test]
    fn successful_transaction_order_is_snapshot_disable_guide_target_enable_restore() {
        let mut journal = sample_journal();
        let mut ops = FakeOps::default();
        let composition_warning = apply_external_state(
            &mut journal,
            &mut ops,
            Duration::from_secs(1),
            || false,
            |_, _| Ok(()),
        )
        .unwrap();
        assert!(composition_warning.is_none());
        assert_eq!(
            ops.calls,
            [
                "wait-window-ready",
                "disable:MONITOR-A",
                "disable:MONITOR-B",
                "mode:guide",
                "wait-window-mode:1280x882",
                "wait-guide-delay:1000ms",
                "mode:target"
            ]
        );

        let errors = restore_external_state(&journal, &mut ops);
        assert!(errors.is_empty());
        assert_eq!(
            &ops.calls[7..],
            [
                "enumerate-monitors",
                "enable:MONITOR-B",
                "enable:MONITOR-A",
                "restore-display"
            ]
        );
        assert_eq!(ops.restored_source, Some(journal.display_source));
    }

    #[test]
    fn pre_stopped_monitors_are_rejected_with_manual_disable_guidance() {
        let mut journal = sample_journal();
        for monitor in &mut journal.monitors {
            monitor.devnode_status = 0;
            monitor.problem_code = CONFIG_MANAGER_PROBLEM_DISABLED;
            monitor.started = false;
            monitor.disableable = false;
        }
        validate_monitor_states(&journal.monitors).unwrap();
        let error = ensure_all_monitors_started_for_auto(&journal.monitors).unwrap_err();
        let detail = error.to_string();
        assert!(detail.contains("检测到 2 个 Monitor 未启动"));
        assert!(detail.contains("其中 2 个已在设备管理器中被禁用"));
        assert!(detail.contains("自动模式会自行禁用并恢复监视器"));
        assert!(detail.contains("请不要在设备管理器中手动禁用监视器"));
        assert!(detail.contains("请先重新启用全部 Monitor"));
        assert!(detail.contains("完全退出 VALORANT 并重新启动游戏"));
    }

    #[test]
    fn mixed_monitor_states_are_rejected_before_the_cycle() {
        let mut journal = sample_journal();
        journal.monitors[1].devnode_status = 0;
        journal.monitors[1].problem_code = CONFIG_MANAGER_PROBLEM_DISABLED;
        journal.monitors[1].started = false;
        journal.monitors[1].disableable = false;
        validate_monitor_states(&journal.monitors).unwrap();

        let error = ensure_all_monitors_started_for_auto(&journal.monitors).unwrap_err();
        let detail = error.to_string();
        assert!(detail.contains("检测到 1 个 Monitor 未启动"));
        assert!(detail.contains("其中 1 个已在设备管理器中被禁用"));
    }

    #[test]
    fn guide_or_target_failure_stops_later_steps() {
        let mut guide_journal = sample_journal();
        let mut guide_ops = FakeOps {
            fail_apply_id: Some("guide".to_string()),
            ..FakeOps::default()
        };
        assert!(apply_external_state(
            &mut guide_journal,
            &mut guide_ops,
            Duration::from_secs(1),
            || false,
            |_, _| Ok(()),
        )
        .is_err());
        assert!(!guide_ops.calls.contains(&"mode:target".to_string()));

        let mut target_journal = sample_journal();
        let mut target_ops = FakeOps {
            fail_apply_id: Some("target".to_string()),
            ..FakeOps::default()
        };
        assert!(apply_external_state(
            &mut target_journal,
            &mut target_ops,
            Duration::from_secs(1),
            || false,
            |_, _| Ok(())
        )
        .is_err());
        assert_eq!(target_ops.calls.last().unwrap(), "mode:target");
    }

    #[test]
    fn window_readiness_and_guide_adoption_failures_stop_later_steps() {
        let mut ready_journal = sample_journal();
        let mut ready_ops = FakeOps {
            fail_window_ready: true,
            ..FakeOps::default()
        };
        assert!(apply_external_state(
            &mut ready_journal,
            &mut ready_ops,
            Duration::from_secs(1),
            || false,
            |_, _| Ok(()),
        )
        .is_err());
        assert_eq!(ready_ops.calls, ["wait-window-ready"]);

        let mut guide_journal = sample_journal();
        let mut guide_ops = FakeOps {
            fail_window_mode: true,
            ..FakeOps::default()
        };
        assert!(apply_external_state(
            &mut guide_journal,
            &mut guide_ops,
            Duration::from_secs(1),
            || false,
            |_, _| Ok(()),
        )
        .is_err());
        assert!(guide_ops.calls.contains(&"mode:guide".to_string()));
        assert!(guide_ops
            .calls
            .contains(&"wait-window-mode:1280x882".to_string()));
        assert!(!guide_ops.calls.contains(&"mode:target".to_string()));
    }

    #[test]
    fn guide_composition_unavailable_warns_but_keeps_precisely_verified_transaction_running() {
        let mut journal = sample_journal();
        let mut ops = FakeOps {
            composition_warning: Some("DWM_E_COMPOSITIONDISABLED (0x80263001)".to_string()),
            ..FakeOps::default()
        };

        let warning = apply_external_state(
            &mut journal,
            &mut ops,
            Duration::from_secs(1),
            || false,
            |_, _| Ok(()),
        )
        .unwrap();

        assert_eq!(
            warning.as_deref(),
            Some("DWM_E_COMPOSITIONDISABLED (0x80263001)")
        );
        assert!(ops.calls.contains(&"wait-window-mode:1280x882".to_string()));
        assert!(ops.calls.contains(&"wait-guide-delay:1000ms".to_string()));
        assert_eq!(ops.calls.last().unwrap(), "mode:target");
    }

    #[test]
    fn partial_disable_failure_is_recoverable_in_reverse_order() {
        let mut journal = sample_journal();
        let mut ops = FakeOps {
            fail_disable: Some("MONITOR-B".to_string()),
            ..FakeOps::default()
        };
        assert!(apply_external_state(
            &mut journal,
            &mut ops,
            Duration::from_secs(1),
            || false,
            |_, _| Ok(())
        )
        .is_err());
        let errors = restore_external_state(&journal, &mut ops);
        assert!(errors.is_empty());
        assert!(ops.calls.ends_with(&[
            "enumerate-monitors".to_string(),
            "enable:MONITOR-A".to_string(),
            "restore-display".to_string(),
        ]));
    }

    #[test]
    fn recovery_attempts_every_monitor_and_display_after_monitor_failure() {
        let journal = sample_journal();
        let mut ops = FakeOps {
            stopped: ["MONITOR-A".to_string(), "MONITOR-B".to_string()]
                .into_iter()
                .collect(),
            fail_enable: Some("MONITOR-B".to_string()),
            fail_restore: true,
            ..FakeOps::default()
        };

        let errors = restore_external_state(&journal, &mut ops);

        assert_eq!(errors.len(), 2);
        assert!(ops.calls.contains(&"enable:MONITOR-A".to_string()));
        assert_eq!(ops.calls.last().unwrap(), "restore-display");
    }

    #[test]
    fn recovery_accepts_non_persistent_monitor_instances_removed_by_reboot() {
        let journal = sample_journal();
        let mut ops = FakeOps {
            not_present: ["MONITOR-A".to_string(), "MONITOR-B".to_string()]
                .into_iter()
                .collect(),
            ..FakeOps::default()
        };

        let errors = restore_external_state(&journal, &mut ops);

        assert!(errors.is_empty());
        assert!(!ops.calls.iter().any(|call| call.starts_with("enable:")));
        assert_eq!(ops.calls.last().unwrap(), "restore-display");
    }

    #[test]
    fn recovery_preserves_enumeration_failure_and_still_restores_display() {
        let journal = sample_journal();
        let mut ops = FakeOps {
            fail_enumerate_monitors: true,
            ..FakeOps::default()
        };

        let errors = restore_external_state(&journal, &mut ops);

        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("injected monitor enumeration failure"));
        assert_eq!(ops.calls.last().unwrap(), "restore-display");
    }

    #[test]
    fn abort_between_steps_does_not_apply_later_mode() {
        let mut journal = sample_journal();
        let mut ops = FakeOps::default();
        let mut checks = 0;
        let result = apply_external_state(
            &mut journal,
            &mut ops,
            Duration::from_secs(1),
            || {
                checks += 1;
                checks >= 3
            },
            |_, _| Ok(()),
        );

        assert!(result.is_err());
        assert!(!ops.calls.iter().any(|call| call.starts_with("mode:")));
    }

    #[test]
    fn guide_delay_wait_aborts_responsively() {
        let mut ops = SystemTransactionOps;
        let started = Instant::now();
        let mut checks = 0;

        let result = ops.wait_for_guide_delay(Duration::from_secs(5), &mut || {
            checks += 1;
            checks >= 2
        });

        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn confirmed_game_exit_reasserts_and_rechecks_config() {
        use std::cell::Cell;

        let root = std::env::temp_dir().join(format!(
            "valstretch-monitor-auto-reassert-{}",
            transaction_id()
        ));
        let windows_client = root.join("WindowsClient");
        fs::create_dir_all(&windows_client).unwrap();
        let ini = windows_client.join("GameUserSettings.ini");
        fs::write(
            &ini,
            "[/Script/ShooterGame.ShooterGameUserSettings]\r\n\
FullscreenMode=1\r\n\
bShouldLetterbox=True\r\n\
bLastConfirmedShouldLetterbox=True\r\n",
        )
        .unwrap();
        let reasserted_files = Cell::new(0);

        reassert_monitor_auto_config_after_exit(&root, GameRegion::Intl, &|event| {
            if let MonitorDisableAutoEvent::ConfigReasserted { files } = event {
                reasserted_files.set(files);
            }
        })
        .unwrap();

        let repaired = fs::read_to_string(&ini).unwrap();
        assert!(repaired.contains("bShouldLetterbox=False\r\n"));
        assert!(repaired.contains("bLastConfirmedShouldLetterbox=False\r\n"));
        assert_eq!(reasserted_files.get(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn process_region_selects_config_without_ui_binding() {
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: PathBuf::from("stale-cn-selection"),
            config_root_intl: PathBuf::from("local-intl-config"),
            target_mode_id: "target".to_string(),
            guide_delay: Duration::from_secs(1),
            poll_interval: Duration::from_millis(250),
            modify_cfg: true,
            window_mode: 1,
            fill: true,
        };
        let process = ValorantProcess {
            pid: 10,
            exe: None,
            live_root: None,
            region: Some(GameRegion::Cn),
            region_detection: RegionDetection::default(),
        };
        assert_eq!(
            select_process_config(&cfg, &process),
            SelectedProcessConfig {
                config_root: Some(PathBuf::from("stale-cn-selection")),
                region: Some(GameRegion::Cn),
                detection_detail: "没有获得路径、父进程、签名或网络连接证据".to_string(),
            }
        );
    }

    #[test]
    fn enable_preparation_accepts_either_ready_region() {
        let root = std::env::temp_dir().join(format!(
            "valstretch-monitor-auto-any-region-{}",
            transaction_id()
        ));
        let windows_client = root.join("WindowsClient");
        fs::create_dir_all(&windows_client).unwrap();
        fs::write(
            windows_client.join("GameUserSettings.ini"),
            "[/Script/ShooterGame.ShooterGameUserSettings]\n\
FullscreenMode=1\n\
bShouldLetterbox=False\n\
bLastConfirmedShouldLetterbox=False\n",
        )
        .unwrap();
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: PathBuf::new(),
            config_root_intl: root.clone(),
            target_mode_id: "target".to_string(),
            guide_delay: Duration::from_secs(1),
            poll_interval: Duration::from_millis(250),
            modify_cfg: true,
            window_mode: 1,
            fill: true,
        };

        let process = ValorantProcess {
            pid: 11,
            exe: None,
            live_root: None,
            region: Some(GameRegion::Intl),
            region_detection: RegionDetection::default(),
        };
        let selected = select_process_config(&cfg, &process);
        assert!(
            optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill).is_none()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn journal_contains_no_valorant_configuration_content() {
        let text = serde_json::to_string_pretty(&sample_journal()).unwrap();
        assert!(!text.contains("GameUserSettings"));
        assert!(!text.contains("letterbox"));
        assert!(!text.contains("ini"));
        assert!(text.contains("original_display_mode"));
        assert!(text.contains("MONITOR-A"));
    }

    #[test]
    fn journal_rejects_missing_source_and_stopped_restore_targets() {
        let mut journal = sample_journal();
        journal.monitors[0].started = false;
        assert!(validate_journal(&journal).is_err());
        let mut encoded = serde_json::to_value(sample_journal()).unwrap();
        encoded.as_object_mut().unwrap().remove("display_source");
        assert!(serde_json::from_value::<MonitorDisableAutoJournal>(encoded).is_err());
    }

    #[test]
    fn incomplete_old_journal_is_preserved_with_explicit_recovery_guidance() {
        let path =
            std::env::temp_dir().join(format!("valstretch-old-journal-{}.json", transaction_id()));
        let mut old = serde_json::to_value(sample_journal()).unwrap();
        old["schema_version"] = serde_json::json!(1);
        old.as_object_mut().unwrap().remove("display_source");
        let bytes = serde_json::to_vec(&old).unwrap();
        fs::write(&path, &bytes).unwrap();
        let error = load_journal_from_path(&path).unwrap_err();
        assert!(format!("{error:#}").contains("不能补齐或迁移旧记录"));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn automatic_restore_accepts_external_reenable_and_restores_remaining_monitors() {
        let journal = sample_journal();
        let mut ops = FakeOps {
            stopped: HashSet::from(["MONITOR-B".into()]),
            ..Default::default()
        };
        assert!(restore_external_state(&journal, &mut ops).is_empty());
        assert_eq!(
            ops.calls,
            ["enumerate-monitors", "enable:MONITOR-B", "restore-display"]
        );
        assert_eq!(ops.restored_source, Some(journal.display_source));
    }

    #[cfg(windows)]
    #[test]
    fn journal_update_waits_for_transient_windows_file_lock() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = std::env::temp_dir().join(format!(
            "valstretch-monitor-auto-journal-lock-{}",
            transaction_id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(JOURNAL_FILE_NAME);
        let mut journal = sample_journal();
        save_journal_to_path(&path, &journal).unwrap();

        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(75));
            drop(lock);
        });

        journal.phase = MonitorAutoTransactionPhase::SwitchingGuideMode;
        save_journal_to_path(&path, &journal).unwrap();
        release.join().unwrap();
        assert_eq!(
            load_journal_from_path(&path).unwrap().unwrap().phase,
            MonitorAutoTransactionPhase::SwitchingGuideMode
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_persisted_phase_remains_recoverable() {
        for phase in [
            MonitorAutoTransactionPhase::Prepared,
            MonitorAutoTransactionPhase::WaitingForGameWindow,
            MonitorAutoTransactionPhase::DisablingMonitors,
            MonitorAutoTransactionPhase::MonitorsDisabled,
            MonitorAutoTransactionPhase::SwitchingGuideMode,
            MonitorAutoTransactionPhase::WaitingForGuideWindow,
            MonitorAutoTransactionPhase::GuideModeApplied,
            MonitorAutoTransactionPhase::WaitingForGuideDelay,
            MonitorAutoTransactionPhase::SwitchingTargetMode,
            MonitorAutoTransactionPhase::Active,
            MonitorAutoTransactionPhase::Restoring,
        ] {
            let mut journal = sample_journal();
            journal.phase = phase;
            let decoded: MonitorDisableAutoJournal =
                serde_json::from_str(&serde_json::to_string(&journal).unwrap()).unwrap();
            validate_journal(&decoded).unwrap();
            let mut ops = FakeOps {
                stopped: ["MONITOR-A".to_string(), "MONITOR-B".to_string()]
                    .into_iter()
                    .collect(),
                ..FakeOps::default()
            };
            assert!(restore_external_state(&decoded, &mut ops).is_empty());
        }
    }

    #[test]
    fn journal_rejects_unknown_fields() {
        let mut value = serde_json::to_value(sample_journal()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("ini_snapshot".to_string(), serde_json::json!("forbidden"));
        assert!(serde_json::from_value::<MonitorDisableAutoJournal>(value).is_err());
    }
}
