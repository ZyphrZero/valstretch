//! 手动禁用 Monitor 路线的设备事务编排。
//!
//! 本模块不读取、写入或恢复 `GameUserSettings.ini`。原有 cfg/ini 路线仍由
//! `config`、`display` 和 `monitor` 维护；这里仅负责 present Monitor devnode 的
//! 禁用、恢复、持久化 journal 与异常退出看门狗。

use crate::monitor_device::{self, MonitorDeviceState};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const JOURNAL_SCHEMA_VERSION: u32 = 3;
const DEVICE_STATE_TIMEOUT: Duration = Duration::from_secs(3);
const JOURNAL_FILE_NAME: &str = "monitor-disable-transaction.json";
#[cfg(windows)]
// 看门狗复用主程序，冷启动需覆盖 Windows 安全扫描；超时后仍严格中止事务。
const WATCHDOG_READY_TIMEOUT: Duration = Duration::from_secs(15);
pub const WATCHDOG_HELPER_ARG: &str = "--valstretch-internal-monitor-watchdog";

/// 持久化事务阶段。恢复逻辑不会只依赖阶段判断，而是逐项检查真实外部状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorDisablePhase {
    Prepared,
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
    pub monitors: Vec<MonitorDeviceState>,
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

/// 禁用设备管理器中全部原本处于 started 状态的 present Monitor。
pub fn disable_all_monitors() -> Result<ActiveMonitorDisableRoute> {
    let path = journal_path()?;
    if path.exists() {
        bail!(
            "存在尚未恢复的 Monitor 禁用路线事务: {}。必须先恢复，拒绝开始新事务",
            path.display()
        );
    }
    if crate::monitor_disable_auto::has_pending_transaction()? {
        bail!("存在尚未恢复的 Monitor 自动事务，拒绝开始手动 Monitor 事务。请以管理员身份重新启动 ValStretch（启动时会自动完成恢复），或重新开启一次自动模式触发恢复，成功后再执行手动禁用");
    }
    if !monitor_device::process_is_elevated()? {
        bail!("禁用 Monitor 路线需要管理员权限；请以管理员身份重新启动 ValStretch");
    }

    let monitors = monitor_device::enumerate_present_monitors()?;
    validate_monitor_states(&monitors)?;
    let mut journal = MonitorDisableJournal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        transaction_id: transaction_id(),
        phase: MonitorDisablePhase::Prepared,
        monitors,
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

    // 始终按禁用的逆序恢复每一个 Monitor devnode。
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

    if errors.is_empty() {
        fs::remove_file(path)
            .with_context(|| format!("删除已完成 journal 失败: {}", path.display()))?;
        Ok(())
    } else {
        bail!(errors.join("\n"))
    }
}

fn validate_monitor_states(monitors: &[MonitorDeviceState]) -> Result<()> {
    if monitors.is_empty() {
        bail!("设备管理器中没有 present Monitor，拒绝开始事务");
    }

    let mut seen = HashSet::with_capacity(monitors.len());
    let mut started = 0usize;
    for monitor in monitors {
        let normalized = monitor.instance_id.to_ascii_uppercase();
        if !seen.insert(normalized) {
            bail!(
                "present Monitor 列表包含重复 instance ID: {}",
                monitor.instance_id
            );
        }
        if monitor.started && !monitor.disableable {
            bail!(
                "Monitor {} 未报告 DN_DISABLEABLE，拒绝执行批量禁用",
                monitor.instance_id
            );
        }
        if monitor.started {
            started += 1;
        }
    }
    if started == 0 {
        bail!("全部 present Monitor 均已停止，没有可禁用的设备");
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

    fn sample_journal() -> MonitorDisableJournal {
        MonitorDisableJournal {
            schema_version: JOURNAL_SCHEMA_VERSION,
            transaction_id: transaction_id(),
            phase: MonitorDisablePhase::Prepared,
            monitors: vec![
                MonitorDeviceState {
                    instance_id: r"DISPLAY\TEST\1".to_string(),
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
        }
    }

    #[test]
    fn journal_round_trip_preserves_all_monitor_states() {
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
        validate_monitor_states(&journal.monitors).unwrap();
    }

    #[test]
    fn monitor_set_rejects_duplicate_instance_ids() {
        let journal = sample_journal();
        let mut monitors = journal.monitors;
        monitors.push(MonitorDeviceState {
            instance_id: r"display\test\1".to_string(),
            devnode_status: 10,
            problem_code: 0,
            started: true,
            disableable: true,
        });

        let error = validate_monitor_states(&monitors).unwrap_err();
        assert!(error.to_string().contains("重复"));
    }

    #[test]
    fn monitor_set_rejects_when_every_device_is_already_stopped() {
        let monitors = vec![MonitorDeviceState {
            instance_id: r"DISPLAY\STOPPED\1".to_string(),
            devnode_status: 0,
            problem_code: 22,
            started: false,
            disableable: false,
        }];
        let error = validate_monitor_states(&monitors).unwrap_err();
        assert!(error.to_string().contains("没有可禁用"));
    }

    #[test]
    fn monitor_set_rejects_started_non_disableable_device() {
        let journal = sample_journal();
        let mut monitors = journal.monitors.clone();
        monitors.push(MonitorDeviceState {
            instance_id: r"DISPLAY\BLOCKED\3".to_string(),
            devnode_status: 8,
            problem_code: 0,
            started: true,
            disableable: false,
        });

        let error = validate_monitor_states(&monitors).unwrap_err();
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
