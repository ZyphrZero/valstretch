//! 自动模式事务持久化（schema 2 journal）、外部状态应用/恢复与崩溃看门狗。

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::display::{self, DisplayModeSnapshot};
use crate::driver_modes::{self, ResolvedDriverMode};
use crate::monitor_device::{self, MonitorDeviceState};
use crate::process;
use crate::recovery::{self, JournalStore, WatchdogSpec};

use super::ensure_same_display_source;
use super::source::DisplaySource;

pub(super) const JOURNAL_SCHEMA_VERSION: u32 = 2;
pub(super) const JOURNAL_FILE_NAME: &str = "monitor-disable-auto-transaction.json";
const DEVICE_STATE_TIMEOUT: Duration = Duration::from_secs(3);
const GAME_WINDOW_READY_TIMEOUT: Duration = Duration::from_secs(60);
const GUIDE_WINDOW_MODE_TIMEOUT: Duration = Duration::from_secs(15);
const GAME_WINDOW_POLL_INTERVAL: Duration = Duration::from_millis(50);
const GAME_WINDOW_STABLE_SAMPLES: usize = 3;
pub(super) const CONFIG_MANAGER_PROBLEM_DISABLED: u32 = 22;
static AUTO_TRANSACTION_LOCK: Mutex<()> = Mutex::new(());
pub const WATCHDOG_HELPER_ARG: &str = "--valstretch-monitor-auto-watchdog";
const WATCHDOG: WatchdogSpec = WatchdogSpec {
    helper_arg: WATCHDOG_HELPER_ARG,
    ready_file_prefix: "monitor-disable-auto-watchdog",
    label: "Monitor 自动恢复看门狗",
};

pub(super) fn pending_recovery_failure_message(error: &anyhow::Error) -> String {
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

pub(super) trait TransactionOps {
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

pub(super) struct SystemTransactionOps;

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

pub(super) fn apply_external_state<O, A, P>(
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

pub(super) fn restore_external_state<O: TransactionOps>(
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

pub(super) fn validate_monitor_states(monitors: &[MonitorDeviceState]) -> Result<()> {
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

pub(super) fn ensure_all_monitors_started_for_auto(monitors: &[MonitorDeviceState]) -> Result<()> {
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

pub(super) fn restore_transaction_if(transaction_id: &str) -> Result<()> {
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

pub(super) fn restore_journal_at_path(
    path: &Path,
    journal: &mut MonitorDisableAutoJournal,
) -> Result<()> {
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

pub(super) fn auto_transaction_guard() -> Result<MutexGuard<'static, ()>> {
    AUTO_TRANSACTION_LOCK
        .lock()
        .map_err(|_| anyhow!("Monitor 自动事务锁损坏；请重启 ValStretch 后重试"))
}

pub(super) fn validate_journal(journal: &MonitorDisableAutoJournal) -> Result<()> {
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

pub(super) fn load_journal_from_path(path: &Path) -> Result<Option<MonitorDisableAutoJournal>> {
    JournalStore::new(path, "Monitor 自动 journal")
        .load(validate_journal)
        .with_context(|| {
            format!(
                "无法加载完整的自动恢复记录 {}。本版本要求包含物理显示源身份的 schema {JOURNAL_SCHEMA_VERSION}，不能补齐或迁移旧记录；请保留该文件和诊断报告。旧记录请先用生成记录的版本正常恢复后再升级；若旧版也无法恢复，需联系开发者核对原显示器及桌面模式后处理，请勿直接删除记录",
                path.display()
            )
        })
}

pub(super) fn save_journal_to_path(path: &Path, journal: &MonitorDisableAutoJournal) -> Result<()> {
    JournalStore::new(path, "Monitor 自动 journal").save(journal, validate_journal)
}

pub(super) fn transaction_id() -> String {
    recovery::transaction_id()
}

pub(super) fn start_recovery_watchdog(journal: &MonitorDisableAutoJournal) -> Result<()> {
    recovery::start_watchdog(&journal_path()?, &journal.transaction_id, WATCHDOG)
}
