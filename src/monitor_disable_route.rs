//! “禁用 Monitor + NVIDIA custom display”独立路线的事务编排。
//!
//! 本模块不读取、写入或恢复 `GameUserSettings.ini`。原有 cfg/ini 路线仍由
//! `config`、`display` 和 `monitor` 维护；这里拥有独立的 journal、应用和恢复流程。

use crate::custom_resolution::{self, CustomModeFingerprint, CustomResolutionSpec};
use crate::display_target::{self, DisplayTargetProbe, MonitorDeviceIdentity, ProbeMapping};
use crate::monitor_device::{self, MonitorDeviceState};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const JOURNAL_SCHEMA_VERSION: u32 = 2;
const DEVICE_STATE_TIMEOUT: Duration = Duration::from_secs(3);
const JOURNAL_FILE_NAME: &str = "monitor-disable-transaction.json";
#[cfg(windows)]
const WATCHDOG_READY_TIMEOUT: Duration = Duration::from_secs(3);
pub const WATCHDOG_HELPER_ARG: &str = "--valstretch-internal-monitor-watchdog";

/// 持久化事务阶段。恢复逻辑不会只依赖阶段判断，而是逐项检查真实外部状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorDisablePhase {
    Prepared,
    MonitorDisabled,
    CustomModeApplied,
    Active,
    Restoring,
}

/// 新路线的持久化恢复记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorDisableJournal {
    pub schema_version: u32,
    pub transaction_id: String,
    pub phase: MonitorDisablePhase,
    pub target: DisplayTargetProbe,
    pub monitors: Vec<MonitorDeviceState>,
    pub nvidia_display_id: u32,
    pub custom_spec: CustomResolutionSpec,
    pub custom_mode: CustomModeFingerprint,
}

/// 当前进程持有的活动新路线事务。
pub struct ActiveMonitorDisableRoute {
    journal: MonitorDisableJournal,
    restored: bool,
}

impl ActiveMonitorDisableRoute {
    pub fn journal(&self) -> &MonitorDisableJournal {
        &self.journal
    }

    /// 显式恢复新路线。失败时 journal 保留，调用方可以再次尝试或在下次启动恢复。
    pub fn restore(&mut self) -> Result<()> {
        if self.restored {
            bail!("Monitor 禁用路线事务已经恢复，拒绝重复恢复");
        }
        restore_journal(&mut self.journal)?;
        self.restored = true;
        Ok(())
    }
}

impl Drop for ActiveMonitorDisableRoute {
    fn drop(&mut self) {
        if self.restored {
            return;
        }
        if let Err(error) = restore_journal(&mut self.journal) {
            log::error!("Monitor 禁用路线 Drop 恢复失败，journal 已保留: {error:#}");
        } else {
            self.restored = true;
        }
    }
}

/// journal 的固定位置，与 `settings.json` 同属 `%APPDATA%/valstretch`。
pub fn journal_path() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join("valstretch").join(JOURNAL_FILE_NAME))
        .context("无法获取用户配置目录")
}

/// 读取尚未恢复的新路线事务。文件不存在返回 `Ok(None)`。
pub fn load_pending_journal() -> Result<Option<MonitorDisableJournal>> {
    load_journal_from_path(&journal_path()?)
}

/// 为主显示器应用独立的新路线。首版严格要求只有一条活动显示路径。
///
/// 此函数不会调用旧路线的 `config::apply_with_backup`、`display::set_resolution`
/// 或 `monitor::apply_all`。
pub fn apply_primary_custom_mode(width: u32, height: u32) -> Result<ActiveMonitorDisableRoute> {
    let path = journal_path()?;
    if path.exists() {
        bail!(
            "存在尚未恢复的 Monitor 禁用路线事务: {}。必须先恢复，拒绝开始新事务",
            path.display()
        );
    }
    if !monitor_device::process_is_elevated()? {
        bail!("禁用 Monitor 路线需要管理员权限；请以管理员身份重新启动 ValStretch");
    }

    let target = select_strict_primary_target()?;
    let target_monitor = require_monitor_mapping(&target)?;
    let nvidia_display_id = *require_nvidia_mapping(&target)?;
    let monitors = monitor_device::enumerate_present_monitors()?;
    validate_monitor_states(target_monitor, &monitors)?;

    let custom_spec =
        CustomResolutionSpec::new(width, height, target.bits_per_pixel, target.refresh_rate);
    custom_spec.validate()?;
    let custom_mode = custom_resolution::prepare_custom_mode(nvidia_display_id, custom_spec)?;
    let mut journal = MonitorDisableJournal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        transaction_id: transaction_id(),
        phase: MonitorDisablePhase::Prepared,
        target,
        monitors,
        nvidia_display_id,
        custom_spec,
        custom_mode,
    };
    save_journal_to_path(&path, &journal)?;

    let apply_result =
        start_recovery_watchdog(&journal).and_then(|()| apply_after_journal(&path, &mut journal));
    if let Err(apply_error) = apply_result {
        let restore_error = restore_journal_at_path(&path, &mut journal).err();
        return match restore_error {
            Some(restore_error) => Err(anyhow!(
                "Monitor 禁用路线应用失败: {apply_error:#}\n随后自动恢复也失败: {restore_error:#}"
            )),
            None => Err(apply_error).context("Monitor 禁用路线应用失败；已自动恢复"),
        };
    }

    Ok(ActiveMonitorDisableRoute {
        journal,
        restored: false,
    })
}

/// 若存在 journal，则尽力恢复并返回 `true`；不存在返回 `false`。
pub fn restore_pending_transaction() -> Result<bool> {
    let path = journal_path()?;
    let Some(mut journal) = load_journal_from_path(&path)? else {
        return Ok(false);
    };
    restore_journal_at_path(&path, &mut journal)?;
    Ok(true)
}

/// 同一 exe 的内部看门狗入口。仅供 `main` 在单实例检查和 GUI 初始化前分流调用。
pub fn run_recovery_watchdog(parent_pid: u32, transaction_id: &str) -> Result<()> {
    imp_watchdog::run(parent_pid, transaction_id)
}

#[cfg(windows)]
fn restore_pending_transaction_if(transaction_id: &str) -> Result<bool> {
    let path = journal_path()?;
    let Some(mut journal) = load_journal_from_path(&path)? else {
        return Ok(false);
    };
    if journal.transaction_id != transaction_id {
        bail!(
            "看门狗事务 ID 不匹配：期望 {transaction_id}，journal 为 {}",
            journal.transaction_id
        );
    }
    restore_journal_at_path(&path, &mut journal)?;
    Ok(true)
}

fn apply_after_journal(path: &Path, journal: &mut MonitorDisableJournal) -> Result<()> {
    for monitor in journal.monitors.iter().filter(|monitor| monitor.started) {
        monitor_device::disable_monitor(&monitor.instance_id, DEVICE_STATE_TIMEOUT)
            .with_context(|| format!("禁用 Monitor {} 失败", monitor.instance_id))?;
    }
    journal.phase = MonitorDisablePhase::MonitorDisabled;
    save_journal_to_path(path, journal)?;

    custom_resolution::create_and_apply_prepared_custom_mode(
        journal.nvidia_display_id,
        journal.custom_spec,
        &journal.custom_mode,
    )?;
    journal.phase = MonitorDisablePhase::CustomModeApplied;
    save_journal_to_path(path, journal)?;

    let scaled_targets = crate::scaling::set_fullscreen_scaling()?;
    if scaled_targets != 1 {
        bail!("新路线首版要求恰好设置 1 个 NVIDIA 缩放目标，实际为 {scaled_targets}");
    }

    journal.phase = MonitorDisablePhase::Active;
    save_journal_to_path(path, journal)?;
    Ok(())
}

fn restore_journal(journal: &mut MonitorDisableJournal) -> Result<()> {
    restore_journal_at_path(&journal_path()?, journal)
}

fn restore_journal_at_path(path: &Path, journal: &mut MonitorDisableJournal) -> Result<()> {
    let mut errors = Vec::new();
    journal.phase = MonitorDisablePhase::Restoring;
    if let Err(error) = save_journal_to_path(path, journal) {
        errors.push(format!("写入 restoring journal 失败: {error:#}"));
    }

    // Revert 恢复 TryCustomDisplay 之前的硬件模式；无 trial 时 NVAPI 按官方语义不执行动作。
    if let Err(error) = custom_resolution::revert_custom_display_trial(journal.nvidia_display_id) {
        errors.push(format!("撤销 custom display trial 失败: {error:#}"));
    }
    match custom_resolution::delete_custom_mode_if_present(
        journal.nvidia_display_id,
        &journal.custom_mode,
    ) {
        Ok(_) => {}
        Err(error) => errors.push(format!("删除本事务 custom mode 失败: {error:#}")),
    }

    // 即使 NVAPI 恢复失败，也始终按禁用的逆序恢复每一个 Monitor devnode。
    for original in journal.monitors.iter().rev() {
        match monitor_device::query_monitor_state(&original.instance_id) {
            Ok(current) if original.started && !current.started => {
                if let Err(error) =
                    monitor_device::enable_monitor(&original.instance_id, DEVICE_STATE_TIMEOUT)
                {
                    errors.push(format!(
                        "重新启用 Monitor {} 失败: {error:#}",
                        original.instance_id
                    ));
                }
            }
            Ok(current) if !original.started && current.started => errors.push(format!(
                "Monitor {} 在事务前未启动，恢复时却处于 started 状态",
                original.instance_id
            )),
            Ok(_) => {}
            Err(error) => errors.push(format!(
                "读取 Monitor {} 恢复状态失败: {error:#}",
                original.instance_id
            )),
        }
    }

    if let Err(error) = verify_restored_target(journal) {
        errors.push(format!("恢复后验证失败: {error:#}"));
    }

    if errors.is_empty() {
        fs::remove_file(path)
            .with_context(|| format!("删除已完成 journal 失败: {}", path.display()))?;
        Ok(())
    } else {
        bail!(errors.join("\n"))
    }
}

fn verify_restored_target(journal: &MonitorDisableJournal) -> Result<()> {
    let original_monitor = require_monitor_mapping(&journal.target)?;
    let targets = display_target::probe_active_display_targets()?;
    let matching = targets
        .iter()
        .filter(|target| {
            matches!(
                &target.monitor,
                ProbeMapping::Matched(monitor)
                    if monitor.instance_id.eq_ignore_ascii_case(&original_monitor.instance_id)
            )
        })
        .collect::<Vec<_>>();
    let [target] = matching.as_slice() else {
        bail!(
            "恢复后应精确找到 1 条原 Monitor 显示路径，实际为 {}",
            matching.len()
        );
    };
    if target.width != journal.target.width || target.height != journal.target.height {
        bail!(
            "恢复后分辨率为 {}x{}，原始为 {}x{}",
            target.width,
            target.height,
            journal.target.width,
            journal.target.height
        );
    }
    if target.refresh_rate != journal.target.refresh_rate {
        bail!(
            "恢复后刷新率为 {}/{}, 原始为 {}/{}",
            target.refresh_rate.numerator,
            target.refresh_rate.denominator,
            journal.target.refresh_rate.numerator,
            journal.target.refresh_rate.denominator
        );
    }
    Ok(())
}

fn select_strict_primary_target() -> Result<DisplayTargetProbe> {
    let mut targets = display_target::probe_active_display_targets()?;
    if targets.len() != 1 {
        bail!(
            "Monitor 禁用路线首版只支持 1 条活动显示路径，当前为 {} 条",
            targets.len()
        );
    }
    let target = targets.remove(0);
    if !target.is_primary {
        bail!("唯一活动显示路径不是 Windows 主显示器");
    }
    if !target.target_available {
        bail!("Windows 报告目标显示路径当前不可用");
    }
    Ok(target)
}

fn require_monitor_mapping(target: &DisplayTargetProbe) -> Result<&MonitorDeviceIdentity> {
    match &target.monitor {
        ProbeMapping::Matched(monitor) => Ok(monitor),
        ProbeMapping::Failed(error) => bail!("Monitor 目标映射失败: {error}"),
    }
}

fn require_nvidia_mapping(target: &DisplayTargetProbe) -> Result<&u32> {
    match &target.nvidia_display_id {
        ProbeMapping::Matched(display_id) => Ok(display_id),
        ProbeMapping::Failed(error) => bail!("NVIDIA display ID 映射失败: {error}"),
    }
}

fn validate_monitor_states(
    target_monitor: &MonitorDeviceIdentity,
    monitors: &[MonitorDeviceState],
) -> Result<()> {
    if monitors.is_empty() {
        bail!("设备管理器中没有 present Monitor，拒绝开始事务");
    }

    let mut seen = HashSet::with_capacity(monitors.len());
    let mut target_matches = 0usize;
    for monitor in monitors {
        let normalized = monitor.instance_id.to_ascii_uppercase();
        if !seen.insert(normalized) {
            bail!(
                "present Monitor 列表包含重复 instance ID: {}",
                monitor.instance_id
            );
        }
        if monitor
            .instance_id
            .eq_ignore_ascii_case(&target_monitor.instance_id)
        {
            target_matches += 1;
            if !monitor.started {
                bail!(
                    "活动显示路径对应的 Monitor {} 当前未启动",
                    monitor.instance_id
                );
            }
        }
        if monitor.started && !monitor.disableable {
            bail!(
                "Monitor {} 未报告 DN_DISABLEABLE，拒绝执行批量禁用",
                monitor.instance_id
            );
        }
    }
    if target_matches != 1 {
        bail!(
            "活动显示路径对应的 Monitor 在 present 列表中应精确出现 1 次，实际为 {target_matches}"
        );
    }
    Ok(())
}

fn load_journal_from_path(path: &Path) -> Result<Option<MonitorDisableJournal>> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path)
        .with_context(|| format!("读取 Monitor 禁用路线 journal 失败: {}", path.display()))?;
    let journal: MonitorDisableJournal = serde_json::from_str(&content)
        .with_context(|| format!("解析 Monitor 禁用路线 journal 失败: {}", path.display()))?;
    if journal.schema_version != JOURNAL_SCHEMA_VERSION {
        bail!(
            "不支持的 Monitor 禁用路线 journal schema {}，当前只支持 {}",
            journal.schema_version,
            JOURNAL_SCHEMA_VERSION
        );
    }
    Ok(Some(journal))
}

fn save_journal_to_path(path: &Path, journal: &MonitorDisableJournal) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建 journal 目录失败: {}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("journal 文件名不是有效 UTF-8")?;
    let temp_path = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        journal.transaction_id,
        write_nonce()
    ));
    let content = serde_json::to_vec_pretty(journal).context("序列化显示事务 journal 失败")?;
    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .with_context(|| format!("创建临时 journal 失败: {}", temp_path.display()))?;
        file.write_all(&content).context("写入临时 journal 失败")?;
        file.write_all(b"\n").context("写入 journal 换行失败")?;
        file.sync_all().context("刷新临时 journal 失败")?;
        replace_file(&temp_path, path)
    })();
    if write_result.is_err() && temp_path.exists() {
        let _ = fs::remove_file(&temp_path);
    }
    write_result
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let from_wide = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let to_wide = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    unsafe {
        MoveFileExW(
            PCWSTR(from_wide.as_ptr()),
            PCWSTR(to_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .with_context(|| {
            format!(
                "原子替换 journal 失败: {} -> {}",
                from.display(),
                to.display()
            )
        })
    }
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> Result<()> {
    fs::rename(from, to).with_context(|| {
        format!(
            "原子替换 journal 失败: {} -> {}",
            from.display(),
            to.display()
        )
    })
}

fn transaction_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{nanos}", std::process::id())
}

fn write_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(windows)]
fn start_recovery_watchdog(journal: &MonitorDisableJournal) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::thread;
    use std::time::Instant;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let ready_path = watchdog_ready_path(&journal.transaction_id)?;
    if ready_path.exists() {
        bail!("看门狗就绪文件已存在: {}", ready_path.display());
    }
    let executable = std::env::current_exe().context("无法获取当前 ValStretch 路径")?;
    let mut child = Command::new(executable)
        .arg(WATCHDOG_HELPER_ARG)
        .arg(std::process::id().to_string())
        .arg(&journal.transaction_id)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("启动 Monitor 恢复看门狗失败")?;

    let deadline = Instant::now() + WATCHDOG_READY_TIMEOUT;
    loop {
        if ready_path.exists() {
            let ready_id = fs::read_to_string(&ready_path)
                .with_context(|| format!("读取看门狗就绪文件失败: {}", ready_path.display()))?;
            if ready_id.trim() != journal.transaction_id {
                let _ = child.kill();
                bail!("看门狗就绪文件事务 ID 不匹配");
            }
            fs::remove_file(&ready_path)
                .with_context(|| format!("删除看门狗就绪文件失败: {}", ready_path.display()))?;
            return Ok(());
        }
        if let Some(status) = child.try_wait().context("读取看门狗进程状态失败")? {
            bail!("Monitor 恢复看门狗在就绪前退出: {status}");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            bail!("等待 Monitor 恢复看门狗就绪超时");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(windows))]
fn start_recovery_watchdog(_journal: &MonitorDisableJournal) -> Result<()> {
    bail!("Monitor 恢复看门狗仅支持 Windows")
}

#[cfg(any(windows, test))]
fn watchdog_ready_path(transaction_id: &str) -> Result<PathBuf> {
    if !valid_transaction_id(transaction_id) {
        bail!("无效的看门狗事务 ID");
    }
    let journal = journal_path()?;
    let parent = journal.parent().context("journal 没有父目录")?;
    Ok(parent.join(format!(".monitor-disable-watchdog-{transaction_id}.ready")))
}

#[cfg(any(windows, test))]
fn valid_transaction_id(value: &str) -> bool {
    let Some((pid, nanos)) = value.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && !nanos.is_empty()
        && pid.bytes().all(|byte| byte.is_ascii_digit())
        && nanos.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(windows)]
mod imp_watchdog {
    use super::*;
    use std::thread;
    use windows::Win32::Foundation::{CloseHandle, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    struct ProcessHandle(windows::Win32::Foundation::HANDLE);

    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub(super) fn run(parent_pid: u32, transaction_id: &str) -> Result<()> {
        if !valid_transaction_id(transaction_id) {
            bail!("无效的看门狗事务 ID");
        }
        let parent = ProcessHandle(unsafe {
            OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid)
                .with_context(|| format!("看门狗无法打开父进程 PID {parent_pid}"))?
        });
        let ready_path = watchdog_ready_path(transaction_id)?;
        if let Some(parent_dir) = ready_path.parent() {
            fs::create_dir_all(parent_dir)
                .with_context(|| format!("创建看门狗就绪目录失败: {}", parent_dir.display()))?;
        }
        let mut ready = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&ready_path)
            .with_context(|| format!("创建看门狗就绪文件失败: {}", ready_path.display()))?;
        ready
            .write_all(transaction_id.as_bytes())
            .context("写入看门狗事务 ID 失败")?;
        ready.sync_all().context("刷新看门狗就绪文件失败")?;
        drop(ready);

        let journal = journal_path()?;
        loop {
            if !journal.exists() {
                return Ok(());
            }
            let wait = unsafe { WaitForSingleObject(parent.0, 100) };
            if wait == WAIT_OBJECT_0 {
                restore_pending_transaction_if(transaction_id)?;
                return Ok(());
            }
            if wait == WAIT_TIMEOUT {
                thread::yield_now();
                continue;
            }
            if wait == WAIT_FAILED {
                bail!("WaitForSingleObject(PID {parent_pid}) 失败");
            }
            bail!("WaitForSingleObject 返回未知状态 {}", wait.0);
        }
    }
}

#[cfg(not(windows))]
mod imp_watchdog {
    use anyhow::{bail, Result};

    pub(super) fn run(_parent_pid: u32, _transaction_id: &str) -> Result<()> {
        bail!("Monitor 恢复看门狗仅支持 Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_target::RationalRefreshRate;
    use crate::monitor_device::MonitorDeviceState;

    fn sample_journal() -> MonitorDisableJournal {
        let monitor = MonitorDeviceIdentity {
            interface_path: r"\\?\display#test".to_string(),
            instance_id: r"DISPLAY\TEST\1".to_string(),
            devnode_status: 8,
            problem_code: 0,
            started: true,
        };
        MonitorDisableJournal {
            schema_version: JOURNAL_SCHEMA_VERSION,
            transaction_id: transaction_id(),
            phase: MonitorDisablePhase::Prepared,
            target: DisplayTargetProbe {
                gdi_device_name: r"\\.\DISPLAY1".to_string(),
                monitor_friendly_name: "Test Monitor".to_string(),
                monitor_device_path: monitor.interface_path.clone(),
                adapter_luid_high: 0,
                adapter_luid_low: 1,
                source_id: 0,
                target_id: 1,
                is_primary: true,
                target_available: true,
                path_flags: 1,
                width: 1920,
                height: 1080,
                bits_per_pixel: 32,
                refresh_rate: RationalRefreshRate {
                    numerator: 60_000,
                    denominator: 1_001,
                },
                output_technology: 5,
                rotation: 1,
                scaling: 1,
                monitor: ProbeMapping::Matched(monitor.clone()),
                nvidia_display_id: ProbeMapping::Matched(123),
            },
            monitors: vec![
                MonitorDeviceState {
                    instance_id: monitor.instance_id.clone(),
                    devnode_status: 10,
                    problem_code: 0,
                    started: true,
                    disableable: true,
                },
                MonitorDeviceState {
                    instance_id: r"DISPLAY\SECONDARY\2".to_string(),
                    devnode_status: 0,
                    problem_code: 22,
                    started: false,
                    disableable: false,
                },
            ],
            nvidia_display_id: 123,
            custom_spec: CustomResolutionSpec::new(
                1440,
                1080,
                32,
                RationalRefreshRate {
                    numerator: 60_000,
                    denominator: 1_001,
                },
            ),
            custom_mode: CustomModeFingerprint {
                width: 1440,
                height: 1080,
                depth: 32,
                color_format: 0,
                src_x_bits: 0.0f32.to_bits(),
                src_y_bits: 0.0f32.to_bits(),
                src_width_bits: 1.0f32.to_bits(),
                src_height_bits: 1.0f32.to_bits(),
                x_ratio_bits: 1.0f32.to_bits(),
                y_ratio_bits: 1.0f32.to_bits(),
                h_visible: 1440,
                h_border: 0,
                h_front_porch: 48,
                h_sync_width: 32,
                h_total: 1600,
                h_sync_polarity: 1,
                v_visible: 1080,
                v_border: 0,
                v_front_porch: 3,
                v_sync_width: 5,
                v_total: 1111,
                v_sync_polarity: 0,
                interlaced: 0,
                pixel_clock_10khz: 10667,
                timing_flags: 0,
                logical_refresh_hz: 60,
                physical_refresh_millihz: 59_940,
                aspect: 0,
                repetition: 1,
                timing_status: 0,
                timing_name: "test".to_string(),
                hw_mode_set_only: false,
            },
        }
    }

    #[test]
    fn journal_round_trip_preserves_exact_refresh_and_identity() {
        let dir = std::env::temp_dir().join(format!(
            "valstretch-monitor-route-journal-{}",
            transaction_id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(JOURNAL_FILE_NAME);
        let journal = sample_journal();
        save_journal_to_path(&path, &journal).unwrap();
        let loaded = load_journal_from_path(&path).unwrap().unwrap();
        assert_eq!(loaded, journal);
        assert_eq!(loaded.monitors.len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn monitor_set_accepts_every_present_monitor() {
        let journal = sample_journal();
        let target_monitor = require_monitor_mapping(&journal.target).unwrap();
        validate_monitor_states(target_monitor, &journal.monitors).unwrap();
    }

    #[test]
    fn monitor_set_rejects_duplicate_instance_ids() {
        let journal = sample_journal();
        let target_monitor = require_monitor_mapping(&journal.target).unwrap();
        let mut monitors = journal.monitors;
        monitors.push(MonitorDeviceState {
            instance_id: target_monitor.instance_id.to_ascii_lowercase(),
            devnode_status: 10,
            problem_code: 0,
            started: true,
            disableable: true,
        });

        let error = validate_monitor_states(target_monitor, &monitors).unwrap_err();
        assert!(error.to_string().contains("重复"));
    }

    #[test]
    fn monitor_set_rejects_missing_active_target() {
        let journal = sample_journal();
        let target_monitor = require_monitor_mapping(&journal.target).unwrap();
        let monitors = vec![journal.monitors[1].clone()];

        let error = validate_monitor_states(target_monitor, &monitors).unwrap_err();
        assert!(error.to_string().contains("实际为 0"));
    }

    #[test]
    fn monitor_set_rejects_started_non_disableable_device() {
        let journal = sample_journal();
        let target_monitor = require_monitor_mapping(&journal.target).unwrap();
        let mut monitors = journal.monitors.clone();
        monitors.push(MonitorDeviceState {
            instance_id: r"DISPLAY\BLOCKED\3".to_string(),
            devnode_status: 8,
            problem_code: 0,
            started: true,
            disableable: false,
        });

        let error = validate_monitor_states(target_monitor, &monitors).unwrap_err();
        assert!(error.to_string().contains("DN_DISABLEABLE"));
    }

    #[test]
    fn journal_rejects_unknown_fields() {
        let mut value = serde_json::to_value(sample_journal()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("unexpected".to_string(), serde_json::Value::Bool(true));
        let error = serde_json::from_value::<MonitorDisableJournal>(value).unwrap_err();
        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn watchdog_transaction_id_rejects_path_content() {
        assert!(valid_transaction_id("123-456789"));
        assert!(!valid_transaction_id("123-../../settings"));
        assert!(!valid_transaction_id("123\\456"));
        assert!(!valid_transaction_id(""));
    }
}
