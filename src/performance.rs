//! 可恢复的 Windows 游戏性能配置。

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const SNAPSHOT_SCHEMA_VERSION: u32 = 1;
const SNAPSHOT_FILE_NAME: &str = "performance-optimization.json";
const HIGH_PERFORMANCE_SCHEME_GUID: &str = "8c5e7fdae8bf4a969a85a6e23a8c635c";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PerformanceSelection {
    pub game_mode: bool,
    pub disable_game_bar_controller: bool,
    pub disable_capture: bool,
    pub high_performance_power_plan: bool,
}

impl PerformanceSelection {
    fn any(self) -> bool {
        self.game_mode
            || self.disable_game_bar_controller
            || self.disable_capture
            || self.high_performance_power_plan
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerformanceStatus {
    pub game_mode_enabled: bool,
    pub game_bar_controller_disabled: bool,
    pub capture_disabled: bool,
    pub high_performance_power_plan: bool,
    pub restore_available: bool,
    pub managed_selection: Option<PerformanceSelection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum DwordSetting {
    AllowAutoGameMode,
    AutoGameModeEnabled,
    GameBarControllerEnabled,
    GameDvrEnabled,
    AppCaptureEnabled,
}

impl DwordSetting {
    fn label(self) -> &'static str {
        match self {
            Self::AllowAutoGameMode => "Windows 游戏模式许可",
            Self::AutoGameModeEnabled => "Windows 游戏模式",
            Self::GameBarControllerEnabled => "控制器启动 Game Bar",
            Self::GameDvrEnabled => "Game DVR",
            Self::AppCaptureEnabled => "后台游戏录制",
        }
    }

    #[cfg(windows)]
    fn registry_location(self) -> (&'static str, &'static str) {
        match self {
            Self::AllowAutoGameMode => ("Software\\Microsoft\\GameBar", "AllowAutoGameMode"),
            Self::AutoGameModeEnabled => ("Software\\Microsoft\\GameBar", "AutoGameModeEnabled"),
            Self::GameBarControllerEnabled => {
                ("Software\\Microsoft\\GameBar", "UseNexusForGameBarEnabled")
            }
            Self::GameDvrEnabled => ("System\\GameConfigStore", "GameDVR_Enabled"),
            Self::AppCaptureEnabled => (
                "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR",
                "AppCaptureEnabled",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DwordSnapshot {
    existed: bool,
    value: u32,
}

impl DwordSnapshot {
    fn capture(value: Option<u32>) -> Self {
        match value {
            Some(value) => Self {
                existed: true,
                value,
            },
            None => Self {
                existed: false,
                value: 0,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PerformanceSnapshot {
    schema_version: u32,
    allow_auto_game_mode: Option<DwordSnapshot>,
    auto_game_mode_enabled: Option<DwordSnapshot>,
    game_bar_controller_enabled: Option<DwordSnapshot>,
    game_dvr_enabled: Option<DwordSnapshot>,
    app_capture_enabled: Option<DwordSnapshot>,
    active_power_scheme: Option<String>,
}

impl PerformanceSnapshot {
    fn selection(&self) -> PerformanceSelection {
        PerformanceSelection {
            game_mode: self.allow_auto_game_mode.is_some(),
            disable_game_bar_controller: self.game_bar_controller_enabled.is_some(),
            disable_capture: self.game_dvr_enabled.is_some(),
            high_performance_power_plan: self.active_power_scheme.is_some(),
        }
    }
}

trait PerformanceOps {
    fn read_dword(&mut self, setting: DwordSetting) -> Result<Option<u32>>;
    fn write_dword(&mut self, setting: DwordSetting, value: u32) -> Result<()>;
    fn delete_dword(&mut self, setting: DwordSetting) -> Result<()>;
    fn active_power_scheme(&mut self) -> Result<String>;
    fn set_active_power_scheme(&mut self, guid: &str) -> Result<()>;
}

pub fn query_status() -> Result<PerformanceStatus> {
    let path = snapshot_path()?;
    let snapshot = load_snapshot_from_path(&path)?;
    let mut ops = SystemPerformanceOps;
    let mut status = query_status_with_ops(&mut ops, snapshot.is_some())?;
    status.managed_selection = snapshot.as_ref().map(PerformanceSnapshot::selection);
    Ok(status)
}

pub fn query_restore_available() -> Result<bool> {
    Ok(load_snapshot_from_path(&snapshot_path()?)?.is_some())
}

pub fn apply(selection: PerformanceSelection) -> Result<PerformanceStatus> {
    let mut ops = SystemPerformanceOps;
    apply_with_ops(&mut ops, &snapshot_path()?, selection)
}

fn query_status_with_ops(
    ops: &mut impl PerformanceOps,
    restore_available: bool,
) -> Result<PerformanceStatus> {
    let allow_game_mode = ops
        .read_dword(DwordSetting::AllowAutoGameMode)
        .context("读取 Windows 游戏模式许可失败")?;
    let game_mode = ops
        .read_dword(DwordSetting::AutoGameModeEnabled)
        .context("读取 Windows 游戏模式状态失败")?;
    let game_bar_controller = ops
        .read_dword(DwordSetting::GameBarControllerEnabled)
        .context("读取控制器启动 Game Bar 状态失败；请确认当前 Windows 用户可以读取 HKCU\\Software\\Microsoft\\GameBar，处理注册表权限或安全软件限制后点击刷新重试")?;
    let game_dvr = ops
        .read_dword(DwordSetting::GameDvrEnabled)
        .context("读取 Game DVR 状态失败")?;
    let app_capture = ops
        .read_dword(DwordSetting::AppCaptureEnabled)
        .context("读取后台游戏录制状态失败")?;
    let active_power_scheme = ops.active_power_scheme().context("读取当前电源计划失败")?;

    Ok(PerformanceStatus {
        game_mode_enabled: allow_game_mode == Some(1) && game_mode == Some(1),
        game_bar_controller_disabled: game_bar_controller == Some(0),
        capture_disabled: game_dvr == Some(0) && app_capture == Some(0),
        high_performance_power_plan: normalize_guid(&active_power_scheme)?
            == HIGH_PERFORMANCE_SCHEME_GUID,
        restore_available,
        managed_selection: None,
    })
}

fn apply_with_ops(
    ops: &mut impl PerformanceOps,
    path: &Path,
    selection: PerformanceSelection,
) -> Result<PerformanceStatus> {
    if path.exists() {
        load_snapshot_from_path(path)?;
        restore_with_ops(ops, path).context(
            "无法调整性能优化组合；写回当前组合的原始设置失败。请按详细原因处理后再次点击“应用所选”",
        )?;
        if !selection.any() {
            let mut status = query_status_with_ops(ops, false)?;
            status.managed_selection = Some(PerformanceSelection::default());
            return Ok(status);
        }
        return apply_fresh_with_ops(ops, path, selection)
            .context("旧性能优化组合已恢复，但应用新的优化组合失败");
    }
    if !selection.any() {
        bail!("未选择任何性能优化项；请至少选择一项后重试");
    }

    apply_fresh_with_ops(ops, path, selection)
}

fn apply_fresh_with_ops(
    ops: &mut impl PerformanceOps,
    path: &Path,
    selection: PerformanceSelection,
) -> Result<PerformanceStatus> {
    let snapshot = capture_snapshot(ops, selection)?;
    save_snapshot_to_path(path, &snapshot)?;

    match apply_external_state(ops, &snapshot)
        .and_then(|()| verify_selection(ops, selection))
        .and_then(|()| query_status_with_ops(ops, true))
    {
        Ok(mut status) => {
            status.managed_selection = Some(selection);
            Ok(status)
        }
        Err(apply_error) => rollback_failed_apply(ops, path, &snapshot, apply_error),
    }
}

fn restore_with_ops(ops: &mut impl PerformanceOps, path: &Path) -> Result<PerformanceStatus> {
    let snapshot = load_snapshot_from_path(path)?.with_context(|| {
        format!(
            "性能优化快照不存在: {}。请点击刷新重新读取状态；需要调整设置时请重新选择项目并点击“应用所选”",
            path.display()
        )
    })?;
    let mut errors = restore_external_state(ops, &snapshot);
    if let Err(error) = verify_snapshot_restored(ops, &snapshot) {
        errors.push(format!("复检原始性能设置失败: {error:#}"));
    }
    if !errors.is_empty() {
        bail!(
            "写回原始性能设置失败；快照已保留在 {}，请按以下原因处理后再次点击“应用所选”:\n{}",
            path.display(),
            errors.join("\n")
        );
    }

    let status = query_status_with_ops(ops, true).context(
        "原始设置已写回，但复检系统状态失败；快照仍保留，请处理读取错误后再次点击“应用所选”",
    )?;
    fs::remove_file(path)
        .with_context(|| format!("原始设置已写回，但删除性能优化快照失败: {}", path.display()))?;
    Ok(PerformanceStatus {
        restore_available: false,
        managed_selection: Some(PerformanceSelection::default()),
        ..status
    })
}

fn capture_snapshot(
    ops: &mut impl PerformanceOps,
    selection: PerformanceSelection,
) -> Result<PerformanceSnapshot> {
    let (allow_auto_game_mode, auto_game_mode_enabled) = if selection.game_mode {
        (
            Some(DwordSnapshot::capture(
                ops.read_dword(DwordSetting::AllowAutoGameMode)
                    .context("保存 Windows 游戏模式许可原值失败")?,
            )),
            Some(DwordSnapshot::capture(
                ops.read_dword(DwordSetting::AutoGameModeEnabled)
                    .context("保存 Windows 游戏模式原值失败")?,
            )),
        )
    } else {
        (None, None)
    };
    let (game_dvr_enabled, app_capture_enabled) = if selection.disable_capture {
        (
            Some(DwordSnapshot::capture(
                ops.read_dword(DwordSetting::GameDvrEnabled)
                    .context("保存 Game DVR 原值失败")?,
            )),
            Some(DwordSnapshot::capture(
                ops.read_dword(DwordSetting::AppCaptureEnabled)
                    .context("保存后台游戏录制原值失败")?,
            )),
        )
    } else {
        (None, None)
    };
    let game_bar_controller_enabled = selection
        .disable_game_bar_controller
        .then(|| {
            ops.read_dword(DwordSetting::GameBarControllerEnabled)
                .context("保存控制器启动 Game Bar 原值失败；请确认当前 Windows 用户可以读取 HKCU\\Software\\Microsoft\\GameBar，处理注册表权限或安全软件限制后重试")
                .map(DwordSnapshot::capture)
        })
        .transpose()?;
    let active_power_scheme = selection
        .high_performance_power_plan
        .then(|| ops.active_power_scheme())
        .transpose()
        .context("保存当前电源计划失败")?
        .map(|guid| normalize_guid(&guid))
        .transpose()?;

    let snapshot = PerformanceSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        allow_auto_game_mode,
        auto_game_mode_enabled,
        game_bar_controller_enabled,
        game_dvr_enabled,
        app_capture_enabled,
        active_power_scheme,
    };
    validate_snapshot(&snapshot)?;
    Ok(snapshot)
}

fn apply_external_state(
    ops: &mut impl PerformanceOps,
    snapshot: &PerformanceSnapshot,
) -> Result<()> {
    if snapshot.allow_auto_game_mode.is_some() {
        ops.write_dword(DwordSetting::AllowAutoGameMode, 1)
            .context("启用 Windows 游戏模式许可失败")?;
        ops.write_dword(DwordSetting::AutoGameModeEnabled, 1)
            .context("启用 Windows 游戏模式失败")?;
    }
    if snapshot.game_bar_controller_enabled.is_some() {
        ops.write_dword(DwordSetting::GameBarControllerEnabled, 0)
            .context("关闭控制器启动 Game Bar 失败；请在 Windows 设置的“游戏 > Game Bar”中手动关闭“允许控制器打开 Game Bar”，然后重试")?;
    }
    if snapshot.game_dvr_enabled.is_some() {
        ops.write_dword(DwordSetting::GameDvrEnabled, 0)
            .context("关闭 Game DVR 失败")?;
        ops.write_dword(DwordSetting::AppCaptureEnabled, 0)
            .context("关闭后台游戏录制失败")?;
    }
    if snapshot.active_power_scheme.is_some() {
        ops.set_active_power_scheme(HIGH_PERFORMANCE_SCHEME_GUID)
            .context("切换高性能电源计划失败；请在 Windows 控制面板的“电源选项”中确认“高性能”计划存在并可启用，然后重试")?;
    }
    Ok(())
}

fn verify_selection(ops: &mut impl PerformanceOps, selection: PerformanceSelection) -> Result<()> {
    let status = query_status_with_ops(ops, true)?;
    if selection.game_mode && !status.game_mode_enabled {
        bail!("Windows 游戏模式写入后复检未生效；请在 Windows 设置中确认游戏模式可用，然后重试");
    }
    if selection.disable_game_bar_controller && !status.game_bar_controller_disabled {
        bail!("控制器启动 Game Bar 写入后复检未关闭；请在 Windows 设置的“游戏 > Game Bar”中手动关闭“允许控制器打开 Game Bar”，检查组织策略或安全软件限制后重试");
    }
    if selection.disable_capture && !status.capture_disabled {
        bail!("后台游戏录制写入后复检未生效；请在 Windows 设置中关闭录制策略或解除组织策略限制，然后重试");
    }
    if selection.high_performance_power_plan && !status.high_performance_power_plan {
        bail!("高性能电源计划切换后复检未生效；请在控制面板“电源选项”中启用该计划，然后重试");
    }
    Ok(())
}

fn rollback_failed_apply(
    ops: &mut impl PerformanceOps,
    path: &Path,
    snapshot: &PerformanceSnapshot,
    apply_error: anyhow::Error,
) -> Result<PerformanceStatus> {
    let mut restore_errors = restore_external_state(ops, snapshot);
    if let Err(error) = verify_snapshot_restored(ops, snapshot) {
        restore_errors.push(format!("复检回滚后的原始性能设置失败: {error:#}"));
    }
    if !restore_errors.is_empty() {
        bail!(
            "性能优化应用失败: {apply_error:#}\n随后写回原始设置也失败；快照已保留在 {}。请按以下原因处理后再次点击“应用所选”:\n{}",
            path.display(),
            restore_errors.join("\n")
        );
    }

    fs::remove_file(path).with_context(|| {
        format!(
            "性能优化应用失败且原始设置已恢复，但删除快照失败: {}",
            path.display()
        )
    })?;
    Err(apply_error).context("性能优化应用失败；已恢复全部原始设置")
}

fn restore_external_state(
    ops: &mut impl PerformanceOps,
    snapshot: &PerformanceSnapshot,
) -> Vec<String> {
    let mut errors = Vec::new();

    if let Some(guid) = &snapshot.active_power_scheme {
        if let Err(error) = ops.set_active_power_scheme(guid) {
            errors.push(format!("恢复原始电源计划 {guid} 失败: {error:#}"));
        }
    }
    for (setting, original) in [
        (
            DwordSetting::AppCaptureEnabled,
            &snapshot.app_capture_enabled,
        ),
        (DwordSetting::GameDvrEnabled, &snapshot.game_dvr_enabled),
        (
            DwordSetting::GameBarControllerEnabled,
            &snapshot.game_bar_controller_enabled,
        ),
        (
            DwordSetting::AutoGameModeEnabled,
            &snapshot.auto_game_mode_enabled,
        ),
        (
            DwordSetting::AllowAutoGameMode,
            &snapshot.allow_auto_game_mode,
        ),
    ] {
        let Some(original) = original else {
            continue;
        };
        let result = if original.existed {
            ops.write_dword(setting, original.value)
        } else {
            ops.delete_dword(setting)
        };
        if let Err(error) = result {
            errors.push(format!("恢复{}失败: {error:#}", setting.label()));
        }
    }
    errors
}

fn verify_snapshot_restored(
    ops: &mut impl PerformanceOps,
    snapshot: &PerformanceSnapshot,
) -> Result<()> {
    for (setting, original) in [
        (
            DwordSetting::AllowAutoGameMode,
            &snapshot.allow_auto_game_mode,
        ),
        (
            DwordSetting::AutoGameModeEnabled,
            &snapshot.auto_game_mode_enabled,
        ),
        (
            DwordSetting::GameBarControllerEnabled,
            &snapshot.game_bar_controller_enabled,
        ),
        (DwordSetting::GameDvrEnabled, &snapshot.game_dvr_enabled),
        (
            DwordSetting::AppCaptureEnabled,
            &snapshot.app_capture_enabled,
        ),
    ] {
        let Some(original) = original else {
            continue;
        };
        let expected = original.existed.then_some(original.value);
        let actual = ops
            .read_dword(setting)
            .with_context(|| format!("复检{}原值失败", setting.label()))?;
        if actual != expected {
            bail!(
                "{}写回后状态不一致（期望 {}，实际 {}）；请确认 Windows 组策略或安全软件没有覆盖该设置，处理后再次点击“应用所选”",
                setting.label(),
                format_optional_dword(expected),
                format_optional_dword(actual),
            );
        }
    }

    if let Some(expected) = &snapshot.active_power_scheme {
        let actual = normalize_guid(&ops.active_power_scheme().context("复检原始电源计划失败")?)?;
        if &actual != expected {
            bail!(
                "原始电源计划写回后状态不一致（期望 {expected}，实际 {actual}）；请在控制面板“电源选项”中解除策略限制，处理后再次点击“应用所选”"
            );
        }
    }
    Ok(())
}

fn format_optional_dword(value: Option<u32>) -> String {
    value
        .map(|value| format!("DWORD {value}"))
        .unwrap_or_else(|| "该值不存在".to_string())
}

fn normalize_guid(value: &str) -> Result<String> {
    let normalized = value
        .trim()
        .trim_matches(|ch| ch == '{' || ch == '}')
        .replace('-', "")
        .to_ascii_lowercase();
    if normalized.len() != 32 || !normalized.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("无效的电源计划 GUID: {value}");
    }
    Ok(normalized)
}

fn validate_snapshot(snapshot: &PerformanceSnapshot) -> Result<()> {
    if snapshot.schema_version != SNAPSHOT_SCHEMA_VERSION {
        bail!(
            "性能优化快照版本不受支持: {}，当前仅支持 {}。请更新 ValStretch；若仍无法恢复，请保留快照文件并反馈",
            snapshot.schema_version,
            SNAPSHOT_SCHEMA_VERSION
        );
    }
    if snapshot.allow_auto_game_mode.is_some() != snapshot.auto_game_mode_enabled.is_some() {
        bail!("性能优化快照中的 Windows 游戏模式原值不完整；请保留快照文件并反馈");
    }
    if snapshot.game_dvr_enabled.is_some() != snapshot.app_capture_enabled.is_some() {
        bail!("性能优化快照中的后台录制原值不完整；请保留快照文件并反馈");
    }
    if snapshot.allow_auto_game_mode.is_none()
        && snapshot.game_bar_controller_enabled.is_none()
        && snapshot.game_dvr_enabled.is_none()
        && snapshot.active_power_scheme.is_none()
    {
        bail!("性能优化快照不包含任何可恢复项目；请删除该无效快照后重新应用");
    }
    for original in [
        snapshot.allow_auto_game_mode.as_ref(),
        snapshot.auto_game_mode_enabled.as_ref(),
        snapshot.game_bar_controller_enabled.as_ref(),
        snapshot.game_dvr_enabled.as_ref(),
        snapshot.app_capture_enabled.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if !original.existed && original.value != 0 {
            bail!("性能优化快照中的缺失注册表值携带了无效数据；请保留快照文件并反馈");
        }
    }
    if let Some(guid) = &snapshot.active_power_scheme {
        normalize_guid(guid)?;
    }
    Ok(())
}

fn snapshot_path() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join("valstretch").join(SNAPSHOT_FILE_NAME))
        .context("无法获取用户配置目录；请确认 Windows 用户配置目录可用后重试")
}

fn load_snapshot_from_path(path: &Path) -> Result<Option<PerformanceSnapshot>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).with_context(|| {
        format!(
            "读取性能优化快照失败: {}。请检查文件权限后重试",
            path.display()
        )
    })?;
    let snapshot: PerformanceSnapshot = serde_json::from_str(&text).with_context(|| {
        format!(
            "解析性能优化快照失败: {}。请保留该文件并反馈",
            path.display()
        )
    })?;
    validate_snapshot(&snapshot)?;
    Ok(Some(snapshot))
}

fn save_snapshot_to_path(path: &Path, snapshot: &PerformanceSnapshot) -> Result<()> {
    validate_snapshot(snapshot)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "创建性能优化快照目录失败: {}。请检查目录权限后重试",
                parent.display()
            )
        })?;
    }
    let temp = path.with_extension("json.tmp");
    let text = serde_json::to_vec_pretty(snapshot).context("序列化性能优化快照失败")?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .with_context(|| {
            format!(
                "创建性能优化临时快照失败: {}。请删除残留临时文件后重试",
                temp.display()
            )
        })?;
    file.write_all(&text).with_context(|| {
        format!(
            "写入性能优化临时快照失败: {}。请检查磁盘空间后重试",
            temp.display()
        )
    })?;
    file.sync_all().with_context(|| {
        format!(
            "刷新性能优化临时快照失败: {}。请检查磁盘后重试",
            temp.display()
        )
    })?;
    drop(file);
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| {
            format!(
                "提交性能优化快照失败: {}。请检查目录权限后重试",
                path.display()
            )
        });
    }
    Ok(())
}

#[cfg(windows)]
struct SystemPerformanceOps;

#[cfg(windows)]
impl PerformanceOps for SystemPerformanceOps {
    fn read_dword(&mut self, setting: DwordSetting) -> Result<Option<u32>> {
        windows_imp::read_dword(setting)
    }

    fn write_dword(&mut self, setting: DwordSetting, value: u32) -> Result<()> {
        windows_imp::write_dword(setting, value)
    }

    fn delete_dword(&mut self, setting: DwordSetting) -> Result<()> {
        windows_imp::delete_dword(setting)
    }

    fn active_power_scheme(&mut self) -> Result<String> {
        windows_imp::active_power_scheme()
    }

    fn set_active_power_scheme(&mut self, guid: &str) -> Result<()> {
        windows_imp::set_active_power_scheme(guid)
    }
}

#[cfg(not(windows))]
struct SystemPerformanceOps;

#[cfg(not(windows))]
impl PerformanceOps for SystemPerformanceOps {
    fn read_dword(&mut self, _setting: DwordSetting) -> Result<Option<u32>> {
        bail!("性能优化仅支持 Windows；请在 Windows 设备上重试")
    }

    fn write_dword(&mut self, _setting: DwordSetting, _value: u32) -> Result<()> {
        bail!("性能优化仅支持 Windows；请在 Windows 设备上重试")
    }

    fn delete_dword(&mut self, _setting: DwordSetting) -> Result<()> {
        bail!("性能优化仅支持 Windows；请在 Windows 设备上重试")
    }

    fn active_power_scheme(&mut self) -> Result<String> {
        bail!("性能优化仅支持 Windows；请在 Windows 设备上重试")
    }

    fn set_active_power_scheme(&mut self, _guid: &str) -> Result<()> {
        bail!("性能优化仅支持 Windows；请在 Windows 设备上重试")
    }
}

#[cfg(windows)]
mod windows_imp {
    use super::{normalize_guid, DwordSetting};
    use anyhow::{bail, Context, Result};
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{
        LocalFree, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HLOCAL,
    };
    use windows::Win32::System::Power::{PowerGetActiveScheme, PowerSetActiveScheme};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD,
        REG_OPEN_CREATE_OPTIONS, REG_VALUE_TYPE,
    };

    struct RegistryKey(HKEY);

    impl Drop for RegistryKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    pub(super) fn read_dword(setting: DwordSetting) -> Result<Option<u32>> {
        let (subkey, value_name) = setting.registry_location();
        let subkey_wide = wide_null(subkey);
        let value_wide = wide_null(value_name);
        unsafe {
            let mut raw = HKEY::default();
            let open = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_wide.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut raw,
            );
            if open == ERROR_FILE_NOT_FOUND || open == ERROR_PATH_NOT_FOUND {
                return Ok(None);
            }
            open.ok().with_context(|| {
                format!("打开注册表 HKCU\\{subkey} 失败；请检查当前用户注册表权限后重试")
            })?;
            let key = RegistryKey(raw);
            let mut kind = REG_VALUE_TYPE::default();
            let mut value = 0u32;
            let mut size = std::mem::size_of::<u32>() as u32;
            let query = RegQueryValueExW(
                key.0,
                PCWSTR(value_wide.as_ptr()),
                None,
                Some(&mut kind),
                Some((&mut value as *mut u32).cast()),
                Some(&mut size),
            );
            if query == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            query.ok().with_context(|| {
                format!(
                    "读取注册表 HKCU\\{subkey}\\{value_name} 失败；请检查当前用户注册表权限后重试"
                )
            })?;
            if kind != REG_DWORD || size != std::mem::size_of::<u32>() as u32 {
                bail!(
                    "注册表 HKCU\\{subkey}\\{value_name} 类型不是 DWORD；请在 Windows 设置中恢复对应选项后重试"
                );
            }
            Ok(Some(value))
        }
    }

    pub(super) fn write_dword(setting: DwordSetting, value: u32) -> Result<()> {
        let (subkey, value_name) = setting.registry_location();
        let subkey_wide = wide_null(subkey);
        let value_wide = wide_null(value_name);
        unsafe {
            let mut raw = HKEY::default();
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_wide.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPEN_CREATE_OPTIONS(0),
                KEY_SET_VALUE,
                None,
                &mut raw,
                None,
            )
            .ok()
            .with_context(|| {
                format!("打开或创建注册表 HKCU\\{subkey} 失败；请检查当前用户注册表权限后重试")
            })?;
            let key = RegistryKey(raw);
            RegSetValueExW(
                key.0,
                PCWSTR(value_wide.as_ptr()),
                None,
                REG_DWORD,
                Some(&value.to_ne_bytes()),
            )
            .ok()
            .with_context(|| {
                format!(
                    "写入注册表 HKCU\\{subkey}\\{value_name} 失败；请检查当前用户注册表权限后重试"
                )
            })?;
        }
        Ok(())
    }

    pub(super) fn delete_dword(setting: DwordSetting) -> Result<()> {
        let (subkey, value_name) = setting.registry_location();
        let subkey_wide = wide_null(subkey);
        let value_wide = wide_null(value_name);
        unsafe {
            let mut raw = HKEY::default();
            let open = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_wide.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut raw,
            );
            if open == ERROR_FILE_NOT_FOUND || open == ERROR_PATH_NOT_FOUND {
                return Ok(());
            }
            open.ok().with_context(|| {
                format!("打开注册表 HKCU\\{subkey} 以恢复原值失败；请检查当前用户注册表权限后重试")
            })?;
            let key = RegistryKey(raw);
            let delete = RegDeleteValueW(key.0, PCWSTR(value_wide.as_ptr()));
            if delete != ERROR_FILE_NOT_FOUND && delete != ERROR_SUCCESS {
                delete.ok().with_context(|| {
                    format!("删除注册表 HKCU\\{subkey}\\{value_name} 以恢复原始缺失状态失败；请检查当前用户注册表权限后重试")
                })?;
            }
        }
        Ok(())
    }

    pub(super) fn active_power_scheme() -> Result<String> {
        unsafe {
            let mut raw: *mut GUID = std::ptr::null_mut();
            PowerGetActiveScheme(None, &mut raw).ok().context(
                "PowerGetActiveScheme 失败；请打开控制面板“电源选项”确认当前计划有效后重试",
            )?;
            if raw.is_null() {
                bail!("PowerGetActiveScheme 返回空 GUID；请在控制面板“电源选项”选择一个有效计划后重试");
            }
            let guid = *raw;
            let freed = LocalFree(Some(HLOCAL(raw.cast())));
            if !freed.0.is_null() {
                bail!("释放 PowerGetActiveScheme 返回的 GUID 失败；请重新启动 ValStretch 后重试");
            }
            Ok(format!("{:032x}", guid.to_u128()))
        }
    }

    pub(super) fn set_active_power_scheme(guid: &str) -> Result<()> {
        let normalized = normalize_guid(guid)?;
        let value = u128::from_str_radix(&normalized, 16)
            .with_context(|| format!("解析电源计划 GUID 失败: {guid}"))?;
        let guid = GUID::from_u128(value);
        unsafe {
            PowerSetActiveScheme(None, Some(&guid))
                .ok()
                .with_context(|| format!("PowerSetActiveScheme({guid:?}) 失败"))?;
        }
        Ok(())
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::{SystemTime, UNIX_EPOCH};

    const BALANCED_SCHEME: &str = "381b4222f69441f09685ff5bb260df2e";

    #[derive(Default)]
    struct MockOps {
        dwords: HashMap<DwordSetting, u32>,
        power_scheme: String,
        fail_once_on_write: Option<DwordSetting>,
        ignore_once_on_write: Option<DwordSetting>,
    }

    impl PerformanceOps for MockOps {
        fn read_dword(&mut self, setting: DwordSetting) -> Result<Option<u32>> {
            Ok(self.dwords.get(&setting).copied())
        }

        fn write_dword(&mut self, setting: DwordSetting, value: u32) -> Result<()> {
            if self.fail_once_on_write == Some(setting) {
                self.fail_once_on_write = None;
                bail!("injected write failure")
            }
            if self.ignore_once_on_write == Some(setting) {
                self.ignore_once_on_write = None;
                return Ok(());
            }
            self.dwords.insert(setting, value);
            Ok(())
        }

        fn delete_dword(&mut self, setting: DwordSetting) -> Result<()> {
            self.dwords.remove(&setting);
            Ok(())
        }

        fn active_power_scheme(&mut self) -> Result<String> {
            Ok(self.power_scheme.clone())
        }

        fn set_active_power_scheme(&mut self, guid: &str) -> Result<()> {
            self.power_scheme = normalize_guid(guid)?;
            Ok(())
        }
    }

    fn temp_snapshot(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("valstretch-performance-{name}-{nonce}.json"))
    }

    fn original_ops() -> MockOps {
        MockOps {
            dwords: HashMap::from([
                (DwordSetting::AllowAutoGameMode, 0),
                (DwordSetting::GameBarControllerEnabled, 1),
                (DwordSetting::GameDvrEnabled, 1),
            ]),
            power_scheme: BALANCED_SCHEME.to_string(),
            fail_once_on_write: None,
            ignore_once_on_write: None,
        }
    }

    #[test]
    fn apply_and_restore_preserve_exact_original_values_and_absence() {
        let path = temp_snapshot("round-trip");
        let mut ops = original_ops();
        let original = ops.dwords.clone();

        let applied = apply_with_ops(
            &mut ops,
            &path,
            PerformanceSelection {
                game_mode: true,
                disable_game_bar_controller: true,
                disable_capture: true,
                high_performance_power_plan: true,
            },
        )
        .unwrap();

        assert!(applied.game_mode_enabled);
        assert!(applied.game_bar_controller_disabled);
        assert!(applied.capture_disabled);
        assert!(applied.high_performance_power_plan);
        assert!(applied.restore_available);
        assert!(path.exists());

        let restored = restore_with_ops(&mut ops, &path).unwrap();
        assert_eq!(ops.dwords, original);
        assert_eq!(ops.power_scheme, BALANCED_SCHEME);
        assert!(!restored.game_bar_controller_disabled);
        assert!(!restored.restore_available);
        assert!(!path.exists());
    }

    #[test]
    fn game_bar_controller_entry_is_snapshotted_applied_and_restored() {
        let path = temp_snapshot("game-bar-controller");
        let mut ops = original_ops();
        ops.dwords.remove(&DwordSetting::GameBarControllerEnabled);
        assert!(!ops
            .dwords
            .contains_key(&DwordSetting::GameBarControllerEnabled));
        assert!(
            !query_status_with_ops(&mut ops, false)
                .unwrap()
                .game_bar_controller_disabled
        );

        let selection = PerformanceSelection {
            disable_game_bar_controller: true,
            ..PerformanceSelection::default()
        };
        let applied = apply_with_ops(&mut ops, &path, selection).unwrap();

        assert!(applied.game_bar_controller_disabled);
        assert_eq!(
            ops.dwords.get(&DwordSetting::GameBarControllerEnabled),
            Some(&0)
        );
        assert_eq!(applied.managed_selection, Some(selection));

        let snapshot = load_snapshot_from_path(&path).unwrap().unwrap();
        assert_eq!(
            snapshot.game_bar_controller_enabled,
            Some(DwordSnapshot {
                existed: false,
                value: 0,
            })
        );

        let restored = restore_with_ops(&mut ops, &path).unwrap();
        assert!(!restored.game_bar_controller_disabled);
        assert!(!ops
            .dwords
            .contains_key(&DwordSetting::GameBarControllerEnabled));
        assert!(!path.exists());
    }

    #[test]
    fn failed_apply_rolls_back_and_removes_snapshot() {
        let path = temp_snapshot("rollback");
        let mut ops = original_ops();
        let original = ops.dwords.clone();
        ops.fail_once_on_write = Some(DwordSetting::GameDvrEnabled);

        let error = apply_with_ops(
            &mut ops,
            &path,
            PerformanceSelection {
                game_mode: true,
                disable_game_bar_controller: true,
                disable_capture: true,
                high_performance_power_plan: true,
            },
        )
        .unwrap_err();

        assert!(format!("{error:#}").contains("已恢复全部原始设置"));
        assert_eq!(ops.dwords, original);
        assert_eq!(ops.power_scheme, BALANCED_SCHEME);
        assert!(!path.exists());
    }

    #[test]
    fn existing_snapshot_can_be_reconfigured_to_a_smaller_selection() {
        let path = temp_snapshot("reconfigure");
        let mut ops = original_ops();
        let original = ops.dwords.clone();

        apply_with_ops(
            &mut ops,
            &path,
            PerformanceSelection {
                game_mode: true,
                disable_game_bar_controller: true,
                disable_capture: true,
                high_performance_power_plan: true,
            },
        )
        .unwrap();

        let status = apply_with_ops(
            &mut ops,
            &path,
            PerformanceSelection {
                game_mode: false,
                disable_game_bar_controller: false,
                disable_capture: true,
                high_performance_power_plan: false,
            },
        )
        .unwrap();

        assert!(!status.game_mode_enabled);
        assert!(status.capture_disabled);
        assert!(!status.high_performance_power_plan);
        assert_eq!(
            status.managed_selection,
            Some(PerformanceSelection {
                game_mode: false,
                disable_game_bar_controller: false,
                disable_capture: true,
                high_performance_power_plan: false,
            })
        );
        assert_eq!(ops.dwords.get(&DwordSetting::AllowAutoGameMode), Some(&0));
        assert!(!ops.dwords.contains_key(&DwordSetting::AutoGameModeEnabled));
        assert_eq!(ops.power_scheme, BALANCED_SCHEME);

        restore_with_ops(&mut ops, &path).unwrap();
        assert_eq!(ops.dwords, original);
        assert!(!path.exists());
    }

    #[test]
    fn existing_snapshot_with_empty_selection_restores_original_settings() {
        let path = temp_snapshot("empty-reconfigure");
        let mut ops = original_ops();
        let original = ops.dwords.clone();

        apply_with_ops(
            &mut ops,
            &path,
            PerformanceSelection {
                game_mode: true,
                disable_game_bar_controller: true,
                disable_capture: true,
                high_performance_power_plan: true,
            },
        )
        .unwrap();

        let status = apply_with_ops(&mut ops, &path, PerformanceSelection::default()).unwrap();

        assert!(!status.game_mode_enabled);
        assert!(!status.capture_disabled);
        assert!(!status.high_performance_power_plan);
        assert!(!status.restore_available);
        assert_eq!(
            status.managed_selection,
            Some(PerformanceSelection::default())
        );
        assert_eq!(ops.dwords, original);
        assert_eq!(ops.power_scheme, BALANCED_SCHEME);
        assert!(!path.exists());
    }

    #[test]
    fn restore_preserves_an_original_state_that_already_matches_the_optimization() {
        let path = temp_snapshot("preoptimized-capture");
        let mut ops = original_ops();
        ops.dwords.insert(DwordSetting::GameDvrEnabled, 0);
        ops.dwords.insert(DwordSetting::AppCaptureEnabled, 0);
        let original = ops.dwords.clone();

        apply_with_ops(
            &mut ops,
            &path,
            PerformanceSelection {
                disable_capture: true,
                ..PerformanceSelection::default()
            },
        )
        .unwrap();

        let status = apply_with_ops(&mut ops, &path, PerformanceSelection::default()).unwrap();

        assert!(status.capture_disabled);
        assert!(!status.restore_available);
        assert_eq!(
            status.managed_selection,
            Some(PerformanceSelection::default())
        );
        assert_eq!(ops.dwords, original);
        assert!(!path.exists());
    }

    #[test]
    fn writeback_noop_is_detected_and_preserves_snapshot_for_retry() {
        let path = temp_snapshot("writeback-noop");
        let mut ops = original_ops();

        apply_with_ops(
            &mut ops,
            &path,
            PerformanceSelection {
                game_mode: false,
                disable_game_bar_controller: false,
                disable_capture: true,
                high_performance_power_plan: false,
            },
        )
        .unwrap();
        ops.ignore_once_on_write = Some(DwordSetting::GameDvrEnabled);

        let error = restore_with_ops(&mut ops, &path).unwrap_err();

        assert!(format!("{error:#}").contains("写回后状态不一致"));
        assert!(path.exists());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_selection_is_rejected_without_creating_snapshot() {
        let path = temp_snapshot("empty");
        let mut ops = original_ops();

        let error = apply_with_ops(&mut ops, &path, PerformanceSelection::default()).unwrap_err();

        assert!(error.to_string().contains("至少选择一项"));
        assert!(!path.exists());
    }

    #[test]
    fn snapshot_rejects_partial_pairs_and_unknown_schema() {
        let partial = PerformanceSnapshot {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            allow_auto_game_mode: Some(DwordSnapshot::capture(Some(1))),
            auto_game_mode_enabled: None,
            game_bar_controller_enabled: None,
            game_dvr_enabled: None,
            app_capture_enabled: None,
            active_power_scheme: None,
        };
        assert!(validate_snapshot(&partial).is_err());

        let unsupported = PerformanceSnapshot {
            schema_version: SNAPSHOT_SCHEMA_VERSION + 1,
            ..partial
        };
        assert!(validate_snapshot(&unsupported).is_err());
    }

    #[test]
    fn power_scheme_guid_normalization_is_strict() {
        assert_eq!(
            normalize_guid("{8C5E7FDA-E8BF-4A96-9A85-A6E23A8C635C}").unwrap(),
            HIGH_PERFORMANCE_SCHEME_GUID
        );
        assert!(normalize_guid("SCHEME_MIN").is_err());
    }
}
