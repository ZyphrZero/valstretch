//! 手动禁用 Monitor 路线的设备事务编排。
//!
//! 本模块不读取、写入或恢复 `GameUserSettings.ini`。原有 cfg/ini 路线仍由
//! `config`、`display` 和 `monitor` 维护；这里仅负责 present Monitor devnode 的
//! 禁用、恢复、持久化 journal 与异常退出看门狗。

use crate::app_paths;
use crate::monitor_device::{self, MonitorDeviceState};
use crate::recovery::{self, JournalStore, WatchdogSpec};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const JOURNAL_SCHEMA_VERSION: u32 = 3;
const DEVICE_STATE_TIMEOUT: Duration = Duration::from_secs(3);
const JOURNAL_FILE_NAME: &str = "monitor-disable-transaction.json";
pub const WATCHDOG_HELPER_ARG: &str = "--valstretch-internal-monitor-watchdog";
const WATCHDOG: WatchdogSpec = WatchdogSpec {
    helper_arg: WATCHDOG_HELPER_ARG,
    ready_file_prefix: "monitor-disable-watchdog",
    label: "Monitor 恢复看门狗",
};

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

    /// 应用单台设备状态，并将该选择保存为本事务的恢复目标。
    pub fn set_monitor_enabled(&mut self, instance_id: &str, enabled: bool) -> Result<()> {
        let index = self
            .journal
            .monitors
            .iter()
            .position(|monitor| monitor.instance_id.eq_ignore_ascii_case(instance_id))
            .with_context(|| {
                format!("Monitor {instance_id} 不在当前事务快照中；请刷新显示器状态后重试")
            })?;
        let current = monitor_device::enumerate_present_monitors()?
            .into_iter()
            .find(|monitor| monitor.instance_id.eq_ignore_ascii_case(instance_id))
            .with_context(|| {
                format!("Monitor {instance_id} 已不在 present 设备列表中；请刷新显示器状态后重试")
            })?;
        let previous = self.journal.monitors[index].clone();
        let path = journal_path()?;

        let mut target = current.clone();
        target.started = enabled;
        self.journal.monitors[index] = target;
        if let Err(error) = save_journal_to_path(&path, &self.journal) {
            self.journal.monitors[index] = previous;
            return Err(error).context("保存 Monitor 手动状态目标失败；设备状态尚未更改");
        }

        let result = if current.started == enabled {
            Ok(current)
        } else if enabled {
            monitor_device::enable_monitor(instance_id, DEVICE_STATE_TIMEOUT)
        } else {
            monitor_device::disable_monitor(instance_id, DEVICE_STATE_TIMEOUT)
        };
        match result {
            Ok(state) => {
                self.journal.monitors[index] = state;
                self.journal.phase = MonitorDisablePhase::Active;
                save_journal_to_path(&path, &self.journal)
                    .context("Monitor 状态已改变，但刷新恢复记录失败；请保持 ValStretch 运行并点击“启用 Monitor”重试")?;
                Ok(())
            }
            Err(operation_error) => {
                self.journal.monitors[index] = previous;
                let rollback = save_journal_to_path(&path, &self.journal);
                match rollback {
                    Ok(()) => Err(operation_error)
                        .with_context(|| format!("设置 Monitor {instance_id} 状态失败")),
                    Err(rollback_error) => Err(anyhow!(
                        "设置 Monitor {instance_id} 状态失败: {operation_error:#}\n恢复原状态记录也失败: {rollback_error:#}"
                    )),
                }
            }
        }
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
    app_paths::file(JOURNAL_FILE_NAME)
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
        transaction_id: recovery::transaction_id(),
        phase: MonitorDisablePhase::Prepared,
        monitors,
    };
    let _diagnostic_scope = crate::diagnostics::transaction(&journal.transaction_id);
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
    let path = journal_path()?;
    recovery::run_watchdog(parent_pid, &path, transaction_id, WATCHDOG, || {
        restore_pending_transaction_if(transaction_id).map(|_| ())
    })
}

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
    let _diagnostic_scope = crate::diagnostics::transaction(&journal.transaction_id);
    crate::diagnostics::observe(
        "manual_monitor_restore",
        serde_json::json!({"journal":journal}),
        || restore_journal_inner(path, journal),
    )
}

fn restore_journal_inner(path: &Path, journal: &mut MonitorDisableJournal) -> Result<()> {
    let mut errors = Vec::new();
    journal.phase = MonitorDisablePhase::Restoring;
    if let Err(error) = save_journal_to_path(path, journal) {
        errors.push(format!("写入 restoring journal 失败: {error:#}"));
    }

    match monitor_device::enumerate_present_monitors() {
        Ok(present) => errors.extend(monitor_device::restore_original_monitor_states(
            &journal.monitors,
            &present,
            |instance_id| {
                monitor_device::enable_monitor(instance_id, DEVICE_STATE_TIMEOUT).map(|_| ())
            },
        )),
        Err(error) => errors.push(format!(
            "枚举当前 present Monitor 以恢复事务失败: {error:#}"
        )),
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
    validate_monitor_snapshot(monitors, true)?;
    for monitor in monitors {
        if monitor.started && !monitor.disableable {
            bail!(
                "Monitor {} 未报告 DN_DISABLEABLE，拒绝执行批量禁用",
                monitor.instance_id
            );
        }
    }
    Ok(())
}

/// 为单台 Monitor 状态操作创建可恢复的手动事务。
pub fn set_monitor_enabled(instance_id: &str, enabled: bool) -> Result<ActiveMonitorDisableRoute> {
    let path = journal_path()?;
    if path.exists() {
        bail!(
            "存在尚未恢复的 Monitor 禁用路线事务: {}。请先点击“启用 Monitor”恢复该事务，再重试",
            path.display()
        );
    }
    if crate::monitor_disable_auto::has_pending_transaction()? {
        bail!("存在尚未恢复的 Monitor 自动事务。请以管理员身份重新启动 ValStretch 完成恢复，再重试单台显示器操作");
    }
    if !monitor_device::process_is_elevated()? {
        bail!("单台 Monitor 操作需要管理员权限；请以管理员身份重新启动 ValStretch，再次点击该显示器的开关");
    }

    let monitors = monitor_device::enumerate_present_monitors()?;
    validate_monitor_snapshot(&monitors, false)?;
    if !monitors
        .iter()
        .any(|monitor| monitor.instance_id.eq_ignore_ascii_case(instance_id))
    {
        bail!("Monitor {instance_id} 已不在 present 设备列表中；请刷新显示器状态后重试");
    }

    let journal = MonitorDisableJournal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        transaction_id: recovery::transaction_id(),
        phase: MonitorDisablePhase::Prepared,
        monitors,
    };
    save_journal_to_path(&path, &journal)?;
    if let Err(error) = start_recovery_watchdog(&journal) {
        let _ = fs::remove_file(&path);
        return Err(error).context("启动 Monitor 恢复看门狗失败，单台显示器尚未更改");
    }

    let mut active = ActiveMonitorDisableRoute {
        journal,
        restored: false,
    };
    if let Err(operation_error) = active.set_monitor_enabled(instance_id, enabled) {
        return match active.restore() {
            Ok(()) => Err(operation_error).context("单台 Monitor 操作失败，已恢复操作前的全部显示器状态"),
            Err(restore_error) => Err(anyhow!(
                "单台 Monitor 操作失败: {operation_error:#}\n随后恢复操作前显示器状态也失败: {restore_error:#}"
            )),
        };
    }
    Ok(active)
}

fn validate_monitor_snapshot(monitors: &[MonitorDeviceState], require_started: bool) -> Result<()> {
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
        if monitor.started {
            started += 1;
        }
    }
    if require_started && started == 0 {
        bail!("全部 present Monitor 均已停止，没有可禁用的设备");
    }
    Ok(())
}

fn load_journal_from_path(path: &Path) -> Result<Option<MonitorDisableJournal>> {
    JournalStore::new(path, "Monitor 禁用路线 journal").load(validate_journal)
}

fn validate_journal(journal: &MonitorDisableJournal) -> Result<()> {
    if journal.schema_version != JOURNAL_SCHEMA_VERSION {
        bail!(
            "不支持的 Monitor 禁用路线 journal schema {}，当前只支持 {}",
            journal.schema_version,
            JOURNAL_SCHEMA_VERSION
        );
    }
    if !recovery::valid_transaction_id(&journal.transaction_id) {
        bail!("Monitor 禁用路线 journal 事务 ID 无效");
    }
    validate_monitor_snapshot(&journal.monitors, false)
}

fn save_journal_to_path(path: &Path, journal: &MonitorDisableJournal) -> Result<()> {
    JournalStore::new(path, "Monitor 禁用路线 journal").save(journal, validate_journal)
}

fn start_recovery_watchdog(journal: &MonitorDisableJournal) -> Result<()> {
    recovery::start_watchdog(&journal_path()?, &journal.transaction_id, WATCHDOG)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_journal() -> MonitorDisableJournal {
        MonitorDisableJournal {
            schema_version: JOURNAL_SCHEMA_VERSION,
            transaction_id: recovery::transaction_id(),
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
            recovery::transaction_id()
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
    fn per_device_restore_targets_allow_every_monitor_to_be_stopped() {
        let monitors = vec![MonitorDeviceState {
            instance_id: r"DISPLAY\STOPPED\1".to_string(),
            devnode_status: 0,
            problem_code: 22,
            started: false,
            disableable: false,
        }];

        validate_monitor_snapshot(&monitors, false).unwrap();
        assert!(validate_monitor_states(&monitors).is_err());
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
        assert!(recovery::valid_transaction_id("123-456789"));
        assert!(!recovery::valid_transaction_id("123-../../settings"));
        assert!(!recovery::valid_transaction_id("123\\456"));
        assert!(!recovery::valid_transaction_id(""));
    }
}
