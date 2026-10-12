//! 旧 cfg/ini 自动路线的持久化恢复事务。

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::config;
use crate::display;
use crate::monitor::Res;
use crate::recovery::{self, JournalStore, WatchdogSpec};

const JOURNAL_SCHEMA_VERSION: u32 = 1;
const JOURNAL_FILE_NAME: &str = "legacy-route-transaction.json";
pub const WATCHDOG_HELPER_ARG: &str = "--valstretch-legacy-route-watchdog";
const WATCHDOG: WatchdogSpec = WatchdogSpec {
    helper_arg: WATCHDOG_HELPER_ARG,
    ready_file_prefix: "legacy-route-watchdog",
    label: "旧 cfg/ini 路线恢复看门狗",
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyRoutePhase {
    Prepared,
    Active,
    Restoring,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRouteJournal {
    schema_version: u32,
    transaction_id: String,
    phase: LegacyRoutePhase,
    target_files: Vec<PathBuf>,
    attempted_files: Vec<PathBuf>,
    original_width: u32,
    original_height: u32,
}

pub fn journal_path() -> Result<PathBuf> {
    crate::app_paths::file(JOURNAL_FILE_NAME)
}

pub(crate) fn begin_transaction(files: &[PathBuf], original: Res) -> Result<String> {
    let path = journal_path()?;
    if path.exists() {
        bail!(
            "存在尚未恢复的旧 cfg/ini 路线事务: {}。请先关闭 VALORANT 并重新启动 ValStretch 完成恢复；恢复成功前拒绝开始新事务，请勿手动删除 journal",
            path.display()
        );
    }
    let journal = LegacyRouteJournal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        transaction_id: recovery::transaction_id(),
        phase: LegacyRoutePhase::Prepared,
        target_files: files.to_vec(),
        attempted_files: Vec::new(),
        original_width: original.0,
        original_height: original.1,
    };
    save_journal_to_path(&path, &journal)?;
    if let Err(watchdog_error) = recovery::start_watchdog(&path, &journal.transaction_id, WATCHDOG)
    {
        return match JournalStore::new(&path, "旧 cfg/ini 路线 journal").remove() {
            Ok(()) => Err(watchdog_error)
                .context("启动旧 cfg/ini 路线恢复看门狗失败；尚未修改 ini 或桌面模式，journal 已清理"),
            Err(remove_error) => Err(anyhow!(
                "启动旧 cfg/ini 路线恢复看门狗失败: {watchdog_error:#}\n清理尚未生效的 journal 也失败: {remove_error:#}。请关闭 VALORANT，检查文件权限后重新启动 ValStretch，让程序处理 {}，请勿手动删除该文件",
                path.display()
            )),
        };
    }
    Ok(journal.transaction_id)
}

pub(crate) fn mark_transaction_active(transaction_id: &str) -> Result<()> {
    let path = journal_path()?;
    let mut journal = load_matching_journal(&path, transaction_id)?;
    journal.phase = LegacyRoutePhase::Active;
    save_journal_to_path(&path, &journal)
}

pub(crate) fn mark_ini_attempted(transaction_id: &str, file: &Path) -> Result<()> {
    let path = journal_path()?;
    let mut journal = load_matching_journal(&path, transaction_id)?;
    if !journal.target_files.iter().any(|target| target == file) {
        bail!(
            "拒绝把非目标 ini 加入旧 cfg/ini 路线恢复事务: {}",
            file.display()
        );
    }
    if !journal
        .attempted_files
        .iter()
        .any(|attempted| attempted == file)
    {
        journal.attempted_files.push(file.to_path_buf());
        save_journal_to_path(&path, &journal)?;
    }
    Ok(())
}

pub(crate) fn finish_transaction(transaction_id: &str) -> Result<()> {
    let path = journal_path()?;
    let _journal = load_matching_journal(&path, transaction_id)?;
    JournalStore::new(&path, "旧 cfg/ini 路线 journal").remove()
}

pub fn restore_pending_transaction() -> Result<Option<Res>> {
    let path = journal_path()?;
    let Some(mut journal) = load_journal_from_path(&path)? else {
        return Ok(None);
    };
    restore_journal_at_path(&path, &mut journal).map(Some)
}

pub fn run_recovery_watchdog(parent_pid: u32, transaction_id: &str) -> Result<()> {
    let path = journal_path()?;
    recovery::run_watchdog(parent_pid, &path, transaction_id, WATCHDOG, || {
        let mut journal = load_matching_journal(&path, transaction_id)?;
        restore_journal_at_path(&path, &mut journal).map(|_| ())
    })
}

fn restore_journal_at_path(path: &Path, journal: &mut LegacyRouteJournal) -> Result<Res> {
    let _diagnostic_scope = crate::diagnostics::transaction(&journal.transaction_id);
    let mut ops = SystemLegacyRecoveryOps;
    crate::diagnostics::observe(
        "legacy_pending_restore",
        serde_json::json!({"journal":journal}),
        || restore_journal_with_ops(path, journal, &mut ops),
    )
}

trait LegacyRecoveryOps {
    fn restore_ini(&mut self, path: &Path) -> Result<()>;
    fn restore_resolution(&mut self, resolution: Res) -> Result<()>;
}

struct SystemLegacyRecoveryOps;

impl LegacyRecoveryOps for SystemLegacyRecoveryOps {
    fn restore_ini(&mut self, path: &Path) -> Result<()> {
        config::restore_backup(path)?;
        Ok(())
    }

    fn restore_resolution(&mut self, resolution: Res) -> Result<()> {
        display::set_resolution(resolution.0, resolution.1)
    }
}

fn restore_journal_with_ops<Ops: LegacyRecoveryOps>(
    path: &Path,
    journal: &mut LegacyRouteJournal,
    ops: &mut Ops,
) -> Result<Res> {
    let mut errors = Vec::new();
    journal.phase = LegacyRoutePhase::Restoring;
    if let Err(error) = save_journal_to_path(path, journal) {
        errors.push(error.context("写入旧路线恢复记录的 restoring 阶段失败"));
    }

    let original = (journal.original_width, journal.original_height);
    if let Err(error) = restore_components_with(
        ops,
        &journal.attempted_files,
        original,
        |ops, file| ops.restore_ini(file),
        |ops, resolution| ops.restore_resolution(resolution),
    ) {
        errors.push(error);
    }

    if errors.is_empty() {
        JournalStore::new(path, "旧 cfg/ini 路线 journal").remove()?;
        Ok(original)
    } else {
        Err(combine_recovery_errors(errors)).with_context(|| {
            format!(
                "旧 cfg/ini 路线恢复未完整完成，恢复记录已保留在 {}。请先完全退出 VALORANT，按提示修复配置文件或桌面分辨率问题，然后重新启动 ValStretch 重试；请勿删除恢复记录",
                path.display()
            )
        })
    }
}

/// 恢复旧 cfg 路线共同拥有的外部状态：先尽力恢复全部已尝试 INI，最后始终恢复桌面。
///
/// 正常退出、即时补偿和崩溃恢复都通过此边界聚合错误，避免三条路径的恢复顺序或
/// 错误对象逐渐分叉。
pub(crate) fn restore_components_with<Ops, RestoreIni, RestoreResolution>(
    ops: &mut Ops,
    files: &[PathBuf],
    original: Res,
    mut restore_ini: RestoreIni,
    mut restore_resolution: RestoreResolution,
) -> Result<Res>
where
    RestoreIni: FnMut(&mut Ops, &Path) -> Result<()>,
    RestoreResolution: FnMut(&mut Ops, Res) -> Result<()>,
{
    let mut errors = Vec::new();

    for file in files {
        if let Err(error) = restore_ini(ops, file) {
            errors.push(error.context(format!("从 .valbak 恢复配置文件 {} 失败", file.display())));
        }
    }

    if let Err(error) = restore_resolution(ops, original) {
        errors.push(error.context(format!(
            "恢复主显示器桌面分辨率到 {}x{} 失败",
            original.0, original.1
        )));
    }

    if errors.is_empty() {
        Ok(original)
    } else {
        Err(combine_recovery_errors(errors))
    }
}

fn combine_recovery_errors(mut errors: Vec<anyhow::Error>) -> anyhow::Error {
    debug_assert!(!errors.is_empty());
    let primary_index = errors
        .iter()
        .position(|error| config::format_config_error_for_user(error).is_some())
        .unwrap_or(0);
    let primary = errors.remove(primary_index);
    if errors.is_empty() {
        return primary;
    }
    let additional = errors
        .iter()
        .map(|error| format!("{error:#}"))
        .collect::<Vec<_>>()
        .join("\n");
    primary.context(format!("其他恢复步骤也失败：\n{additional}"))
}

fn load_matching_journal(path: &Path, transaction_id: &str) -> Result<LegacyRouteJournal> {
    let journal = load_journal_from_path(path)?.with_context(|| {
        format!(
            "旧 cfg/ini 路线 journal 已丢失: {}。无法确认恢复所有权，请关闭 VALORANT 后重新启动 ValStretch",
            path.display()
        )
    })?;
    if journal.transaction_id != transaction_id {
        bail!(
            "旧 cfg/ini 路线事务 ID 不匹配: expected {transaction_id}, actual {}。拒绝删除或覆盖其他事务，请关闭 VALORANT 后重新启动 ValStretch",
            journal.transaction_id
        );
    }
    Ok(journal)
}

fn load_journal_from_path(path: &Path) -> Result<Option<LegacyRouteJournal>> {
    JournalStore::new(path, "旧 cfg/ini 路线 journal").load(validate_journal)
}

fn save_journal_to_path(path: &Path, journal: &LegacyRouteJournal) -> Result<()> {
    JournalStore::new(path, "旧 cfg/ini 路线 journal").save(journal, validate_journal)
}

fn validate_journal(journal: &LegacyRouteJournal) -> Result<()> {
    if journal.schema_version != JOURNAL_SCHEMA_VERSION {
        bail!(
            "旧 cfg/ini 路线 journal schema 不兼容: expected {}, actual {}",
            JOURNAL_SCHEMA_VERSION,
            journal.schema_version
        );
    }
    if !recovery::valid_transaction_id(&journal.transaction_id) {
        bail!("旧 cfg/ini 路线 journal 事务 ID 无效");
    }
    if journal.original_width == 0 || journal.original_height == 0 {
        bail!("旧 cfg/ini 路线 journal 原始桌面分辨率无效");
    }
    if journal.target_files.is_empty() {
        bail!("旧 cfg/ini 路线 journal 没有目标 ini 文件");
    }
    validate_ini_paths(&journal.target_files, "目标")?;
    validate_ini_paths(&journal.attempted_files, "已尝试")?;
    if journal
        .attempted_files
        .iter()
        .any(|file| !journal.target_files.contains(file))
    {
        bail!("旧 cfg/ini 路线 journal 的已尝试列表包含非目标 ini");
    }
    Ok(())
}

fn validate_ini_paths(files: &[PathBuf], kind: &str) -> Result<()> {
    let mut unique = HashSet::with_capacity(files.len());
    for file in files {
        if !file.is_absolute() {
            bail!(
                "旧 cfg/ini 路线 journal 的{kind}列表包含非绝对路径: {}",
                file.display()
            );
        }
        let is_settings_ini = file
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("GameUserSettings.ini"));
        if !is_settings_ini {
            bail!(
                "旧 cfg/ini 路线 journal 的{kind}列表包含非 GameUserSettings.ini 路径: {}",
                file.display()
            );
        }
        let normalized = file.to_string_lossy().to_ascii_lowercase();
        if !unique.insert(normalized) {
            bail!(
                "旧 cfg/ini 路线 journal 的{kind}列表包含重复 ini 路径: {}",
                file.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;

    fn test_path(tag: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!(
                "valstretch-legacy-recovery-{tag}-{}",
                recovery::transaction_id()
            ))
            .join(JOURNAL_FILE_NAME)
    }

    fn sample_journal(path: &Path) -> LegacyRouteJournal {
        let ini = path
            .parent()
            .unwrap()
            .join("Config")
            .join("WindowsClient")
            .join("GameUserSettings.ini");
        LegacyRouteJournal {
            schema_version: JOURNAL_SCHEMA_VERSION,
            transaction_id: recovery::transaction_id(),
            phase: LegacyRoutePhase::Prepared,
            target_files: vec![ini],
            attempted_files: Vec::new(),
            original_width: 2560,
            original_height: 1440,
        }
    }

    #[test]
    fn journal_round_trip_preserves_exact_files_and_resolution() {
        let path = test_path("round-trip");
        let journal = sample_journal(&path);
        save_journal_to_path(&path, &journal).unwrap();

        let loaded = load_journal_from_path(&path).unwrap().unwrap();

        assert_eq!(loaded, journal);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn journal_rejects_relative_or_unrelated_paths() {
        let path = test_path("invalid-paths");
        let mut journal = sample_journal(&path);
        journal.target_files = vec![PathBuf::from("GameUserSettings.ini")];
        assert!(validate_journal(&journal)
            .unwrap_err()
            .to_string()
            .contains("非绝对路径"));

        journal.target_files = vec![path.parent().unwrap().join("settings.json")];
        assert!(validate_journal(&journal)
            .unwrap_err()
            .to_string()
            .contains("非 GameUserSettings.ini"));
    }

    #[test]
    fn journal_rejects_duplicate_paths_case_insensitively() {
        let path = test_path("duplicate");
        let mut journal = sample_journal(&path);
        journal.target_files.push(journal.target_files[0].clone());
        assert!(validate_journal(&journal)
            .unwrap_err()
            .to_string()
            .contains("重复"));
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum RecoveryCall {
        Ini(PathBuf),
        Resolution(Res),
    }

    #[derive(Default)]
    struct FakeRecoveryOps {
        calls: Vec<RecoveryCall>,
        ini_errors: HashMap<PathBuf, String>,
        resolution_error: Option<String>,
    }

    impl LegacyRecoveryOps for FakeRecoveryOps {
        fn restore_ini(&mut self, path: &Path) -> Result<()> {
            self.calls.push(RecoveryCall::Ini(path.to_path_buf()));
            if let Some(error) = self.ini_errors.get(path) {
                bail!(error.clone());
            }
            Ok(())
        }

        fn restore_resolution(&mut self, resolution: Res) -> Result<()> {
            self.calls.push(RecoveryCall::Resolution(resolution));
            if let Some(error) = &self.resolution_error {
                bail!(error.clone());
            }
            Ok(())
        }
    }

    #[test]
    fn automatic_restore_preserves_structured_read_only_guidance() {
        let path = test_path("structured-read-only");
        let ini = sample_journal(&path).target_files.remove(0);
        fs::create_dir_all(ini.parent().unwrap()).unwrap();
        fs::write(&ini, "current").unwrap();
        fs::write(config::backup_path(&ini), "original").unwrap();
        let mut permissions = fs::metadata(&ini).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&ini, permissions).unwrap();

        let error = restore_components_with(
            &mut (),
            std::slice::from_ref(&ini),
            (2560, 1440),
            |_ops, file| config::restore_backup(file).map(|_| ()),
            |_ops, _resolution| Ok(()),
        )
        .expect_err("read-only target must prevent automatic config restore");
        let user_message = config::format_config_error_for_user(&error)
            .expect("automatic restore must preserve the typed config access cause");

        assert!(user_message.contains(&format!("- 配置文件：{}", ini.display())));
        assert!(user_message.contains("原因：配置文件带有“只读”属性。"));
        assert!(format!("{error:#}").contains("从 .valbak 恢复"));

        let mut permissions = fs::metadata(&ini).unwrap().permissions();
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
        fs::set_permissions(&ini, permissions).unwrap();
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn crash_restore_continues_after_ini_failure_and_keeps_journal() {
        let path = test_path("restore-errors");
        let mut journal = sample_journal(&path);
        let second = path
            .parent()
            .unwrap()
            .join("Other")
            .join("GameUserSettings.ini");
        journal.target_files.push(second.clone());
        journal.attempted_files = journal.target_files.clone();
        save_journal_to_path(&path, &journal).unwrap();
        let mut ops = FakeRecoveryOps::default();
        ops.ini_errors
            .insert(journal.target_files[0].clone(), "locked ini".to_string());
        ops.resolution_error = Some("display rejected mode".to_string());

        let error = restore_journal_with_ops(&path, &mut journal, &mut ops).unwrap_err();
        let technical = format!("{error:#}");

        assert!(technical.contains("locked ini"));
        assert!(technical.contains("display rejected mode"));
        assert_eq!(
            ops.calls,
            [
                RecoveryCall::Ini(journal.target_files[0].clone()),
                RecoveryCall::Ini(second),
                RecoveryCall::Resolution((2560, 1440)),
            ]
        );
        assert!(path.exists());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn successful_crash_restore_deletes_journal() {
        let path = test_path("restore-success");
        let mut journal = sample_journal(&path);
        journal.attempted_files = journal.target_files.clone();
        save_journal_to_path(&path, &journal).unwrap();
        let mut ops = FakeRecoveryOps::default();

        let restored = restore_journal_with_ops(&path, &mut journal, &mut ops).unwrap();

        assert_eq!(restored, (2560, 1440));
        assert!(!path.exists());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn prepared_transaction_does_not_restore_unattempted_targets() {
        let path = test_path("unattempted");
        let mut journal = sample_journal(&path);
        save_journal_to_path(&path, &journal).unwrap();
        let mut ops = FakeRecoveryOps::default();

        restore_journal_with_ops(&path, &mut journal, &mut ops).unwrap();

        assert_eq!(ops.calls, [RecoveryCall::Resolution((2560, 1440))]);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
