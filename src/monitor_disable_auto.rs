//! 自动拉伸状态机：监控 VALORANT 进程，编排 Monitor 禁用、引导/目标模式切换与完整恢复。
//!
//! 本模块仅拥有 Monitor devnode 和桌面显示模式；`GameUserSettings.ini` 协作交由 `cfg_sync`
//! 尽力维护，不进入 journal，也不会在退出时回写旧值。

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::display::{self, DisplayModeSnapshot};
use crate::driver_modes::{self, DriverModeCatalog, ResolvedDriverMode};
use crate::manual_display_state;
use crate::monitor_device;
use crate::monitor_disable_route;
use crate::process::{self, GameRegion, ProcessWatcher, ValorantProcess};
use crate::settings::{MAX_MONITOR_AUTO_GUIDE_DELAY_MS, MIN_MONITOR_AUTO_GUIDE_DELAY_MS};

mod cfg_sync;
mod observation;
mod source;
mod transaction;

#[cfg(test)]
mod tests;

pub use source::DisplaySource;
pub use transaction::{
    has_pending_transaction, journal_path, load_pending_journal, restore_pending_transaction,
    run_recovery_watchdog, set_monitor_enabled_during_auto, MonitorAutoTransactionPhase,
    MonitorDisableAutoJournal, WATCHDOG_HELPER_ARG,
};

use cfg_sync::{
    config_warning_detail, optional_config_warning_with_targets,
    reassert_monitor_auto_config_after_exit, select_process_config, SelectedProcessConfig,
};
use transaction::{
    apply_external_state, auto_transaction_guard, ensure_all_monitors_started_for_auto,
    pending_recovery_failure_message, restore_journal_at_path, restore_transaction_if,
    save_journal_to_path, start_recovery_watchdog, transaction_id, validate_monitor_states,
    SystemTransactionOps, JOURNAL_SCHEMA_VERSION,
};

const PROCESS_EXIT_CHECK_INTERVAL: Duration = Duration::from_millis(100);
const AUTO_TARGET_REQUIRED_GUIDANCE: &str = "所选自动目标已不存在或不可用。请先创建需要的拉伸分辨率，再在“可应用分辨率”列表中点击“设为目标”；1280x882 是引导分辨率";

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
    /// 完成开启前预检，并启动独立监控线程。
    pub fn start<F>(cfg: MonitorDisableAutoConfig, callback: F) -> Result<Self>
    where
        F: Fn(MonitorDisableAutoEvent) + Send + 'static,
    {
        validate_runtime_config(&cfg)?;
        // 发现未完成恢复记录时先就地恢复，成功则清理 journal 继续开启；失败时保留记录并拒绝开启。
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
        bail!("自动拉伸需要管理员权限；请以管理员身份重新启动 ValStretch 后再开启自动模式");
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
    // 先锁定用户明确选择的目标；目标缺失时不得因创建引导模式而产生写操作。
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

pub(super) fn ensure_same_display_source(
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
                                if let Err(error) = reassert_monitor_auto_config_after_exit(
                                    config_root,
                                    region,
                                    cfg.window_mode,
                                    cfg.fill,
                                    &callback,
                                ) {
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
