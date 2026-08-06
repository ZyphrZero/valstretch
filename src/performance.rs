//! 即时写入并复检的 Windows 游戏性能配置。

use anyhow::{bail, Context, Result};

const HIGH_PERFORMANCE_SCHEME_GUID: &str = "8c5e7fdae8bf4a969a85a6e23a8c635c";
const BALANCED_SCHEME_GUID: &str = "381b4222f69441f09685ff5bb260df2e";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerformanceOption {
    GameMode,
    DisableGameBarController,
    DisableCapture,
    HighPerformancePowerPlan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerformanceStatus {
    pub game_mode_enabled: bool,
    pub game_bar_controller_disabled: bool,
    pub capture_disabled: bool,
    pub high_performance_power_plan: bool,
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

trait PerformanceOps {
    fn read_dword(&mut self, setting: DwordSetting) -> Result<Option<u32>>;
    fn write_dword(&mut self, setting: DwordSetting, value: u32) -> Result<()>;
    fn active_power_scheme(&mut self) -> Result<String>;
    fn set_active_power_scheme(&mut self, guid: &str) -> Result<()>;
}

pub fn query_status() -> Result<PerformanceStatus> {
    let mut ops = SystemPerformanceOps;
    query_status_with_ops(&mut ops)
}

pub fn set_option(option: PerformanceOption, enabled: bool) -> Result<PerformanceStatus> {
    let mut ops = SystemPerformanceOps;
    set_option_with_ops(&mut ops, option, enabled)
}

fn query_status_with_ops(ops: &mut impl PerformanceOps) -> Result<PerformanceStatus> {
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
    })
}

fn set_option_with_ops(
    ops: &mut impl PerformanceOps,
    option: PerformanceOption,
    enabled: bool,
) -> Result<PerformanceStatus> {
    write_option(ops, option, enabled)
        .and_then(|()| verify_option(ops, option, enabled))
        .and_then(|()| query_status_with_ops(ops))
        .context(
            "性能开关会即时同步 Windows，失败前已成功的写入不会自动恢复。请点击刷新确认实际状态，按详细原因处理后再次拨动对应开关重试",
        )
}

fn write_option(
    ops: &mut impl PerformanceOps,
    option: PerformanceOption,
    enabled: bool,
) -> Result<()> {
    match option {
        PerformanceOption::GameMode => {
            let value = u32::from(enabled);
            ops.write_dword(DwordSetting::AllowAutoGameMode, value)
                .with_context(|| format!("{} Windows 游戏模式许可失败；请检查 HKCU\\Software\\Microsoft\\GameBar 的当前用户写入权限、组织策略或安全软件限制后重试", action("启用", "关闭", enabled)))?;
            ops.write_dword(DwordSetting::AutoGameModeEnabled, value)
                .with_context(|| format!("{} Windows 游戏模式失败；请在 Windows 设置的“游戏 > 游戏模式”中确认该开关可修改后重试", action("启用", "关闭", enabled)))?;
        }
        PerformanceOption::DisableGameBarController => {
            let value = u32::from(!enabled);
            ops.write_dword(DwordSetting::GameBarControllerEnabled, value)
                .with_context(|| format!("{}控制器启动 Game Bar 失败；请在 Windows 设置的“游戏 > Game Bar”中确认“允许控制器打开 Game Bar”可修改，处理组织策略或安全软件限制后重试", action("关闭", "启用", enabled)))?;
        }
        PerformanceOption::DisableCapture => {
            let value = u32::from(!enabled);
            ops.write_dword(DwordSetting::GameDvrEnabled, value)
                .with_context(|| format!("{} Game DVR 失败；请检查 HKCU\\System\\GameConfigStore 的当前用户写入权限或组织策略后重试", action("关闭", "启用", enabled)))?;
            ops.write_dword(DwordSetting::AppCaptureEnabled, value)
                .with_context(|| format!("{}后台游戏录制失败；请在 Windows 设置的“游戏 > 捕获”中确认后台录制可修改后重试", action("关闭", "启用", enabled)))?;
        }
        PerformanceOption::HighPerformancePowerPlan => {
            let (guid, label) = if enabled {
                (HIGH_PERFORMANCE_SCHEME_GUID, "高性能")
            } else {
                (BALANCED_SCHEME_GUID, "平衡")
            };
            ops.set_active_power_scheme(guid).with_context(|| {
                format!("切换到 Windows 内置“{label}”电源计划失败；请在控制面板“电源选项”中确认该计划存在并可手动启用，处理组织策略后重试")
            })?;
        }
    }
    Ok(())
}

fn verify_option(
    ops: &mut impl PerformanceOps,
    option: PerformanceOption,
    enabled: bool,
) -> Result<()> {
    match option {
        PerformanceOption::GameMode => {
            let expected = u32::from(enabled);
            verify_dword(
                ops,
                DwordSetting::AllowAutoGameMode,
                expected,
                "Windows 游戏模式许可",
            )?;
            verify_dword(
                ops,
                DwordSetting::AutoGameModeEnabled,
                expected,
                "Windows 游戏模式",
            )?;
        }
        PerformanceOption::DisableGameBarController => verify_dword(
            ops,
            DwordSetting::GameBarControllerEnabled,
            u32::from(!enabled),
            "控制器启动 Game Bar",
        )?,
        PerformanceOption::DisableCapture => {
            let expected = u32::from(!enabled);
            verify_dword(ops, DwordSetting::GameDvrEnabled, expected, "Game DVR")?;
            verify_dword(
                ops,
                DwordSetting::AppCaptureEnabled,
                expected,
                "后台游戏录制",
            )?;
        }
        PerformanceOption::HighPerformancePowerPlan => {
            let (expected, label) = if enabled {
                (HIGH_PERFORMANCE_SCHEME_GUID, "高性能")
            } else {
                (BALANCED_SCHEME_GUID, "平衡")
            };
            let actual = ops.active_power_scheme().context(
                "复检当前电源计划失败；请打开控制面板“电源选项”确认活动计划后点击刷新重试",
            )?;
            let actual_normalized = normalize_guid(&actual)?;
            if actual_normalized != expected {
                bail!("电源计划切换后复检未生效：期望 Windows 内置“{label}”计划 {expected}，实际为 {actual_normalized}；请检查组织策略或电源管理软件限制后重试");
            }
        }
    }
    Ok(())
}

fn verify_dword(
    ops: &mut impl PerformanceOps,
    setting: DwordSetting,
    expected: u32,
    label: &str,
) -> Result<()> {
    let actual = ops.read_dword(setting).with_context(|| {
        format!("复检{label}注册表值失败；请检查当前用户注册表读取权限后点击刷新重试")
    })?;
    if actual != Some(expected) {
        bail!("{label}写入后复检未生效：期望 DWORD {expected}，实际为 {actual:?}；请检查 Windows 设置、组织策略或安全软件是否覆盖该值，处理后重试");
    }
    Ok(())
}

fn action<'a>(enabled: &'a str, disabled: &'a str, value: bool) -> &'a str {
    if value {
        enabled
    } else {
        disabled
    }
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
        LocalFree, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HLOCAL,
    };
    use windows::Win32::System::Power::{PowerGetActiveScheme, PowerSetActiveScheme};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_OPEN_CREATE_OPTIONS,
        REG_VALUE_TYPE,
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

        fn active_power_scheme(&mut self) -> Result<String> {
            Ok(self.power_scheme.clone())
        }

        fn set_active_power_scheme(&mut self, guid: &str) -> Result<()> {
            self.power_scheme = normalize_guid(guid)?;
            Ok(())
        }
    }

    fn original_ops() -> MockOps {
        MockOps {
            dwords: HashMap::from([
                (DwordSetting::AllowAutoGameMode, 0),
                (DwordSetting::GameBarControllerEnabled, 1),
                (DwordSetting::GameDvrEnabled, 1),
            ]),
            power_scheme: BALANCED_SCHEME_GUID.to_string(),
            fail_once_on_write: None,
            ignore_once_on_write: None,
        }
    }

    #[test]
    fn every_switch_synchronizes_on_and_off_values() {
        let mut ops = original_ops();
        for option in [
            PerformanceOption::GameMode,
            PerformanceOption::DisableGameBarController,
            PerformanceOption::DisableCapture,
            PerformanceOption::HighPerformancePowerPlan,
        ] {
            set_option_with_ops(&mut ops, option, true).unwrap();
        }
        assert_eq!(ops.dwords.get(&DwordSetting::AllowAutoGameMode), Some(&1));
        assert_eq!(ops.dwords.get(&DwordSetting::AutoGameModeEnabled), Some(&1));
        assert_eq!(
            ops.dwords.get(&DwordSetting::GameBarControllerEnabled),
            Some(&0)
        );
        assert_eq!(ops.dwords.get(&DwordSetting::GameDvrEnabled), Some(&0));
        assert_eq!(ops.dwords.get(&DwordSetting::AppCaptureEnabled), Some(&0));
        assert_eq!(ops.power_scheme, HIGH_PERFORMANCE_SCHEME_GUID);

        for option in [
            PerformanceOption::GameMode,
            PerformanceOption::DisableGameBarController,
            PerformanceOption::DisableCapture,
            PerformanceOption::HighPerformancePowerPlan,
        ] {
            set_option_with_ops(&mut ops, option, false).unwrap();
        }
        assert_eq!(ops.dwords.get(&DwordSetting::AllowAutoGameMode), Some(&0));
        assert_eq!(ops.dwords.get(&DwordSetting::AutoGameModeEnabled), Some(&0));
        assert_eq!(
            ops.dwords.get(&DwordSetting::GameBarControllerEnabled),
            Some(&1)
        );
        assert_eq!(ops.dwords.get(&DwordSetting::GameDvrEnabled), Some(&1));
        assert_eq!(ops.dwords.get(&DwordSetting::AppCaptureEnabled), Some(&1));
        assert_eq!(ops.power_scheme, BALANCED_SCHEME_GUID);
    }

    #[test]
    fn one_switch_only_touches_its_own_settings() {
        let mut ops = original_ops();
        let original = ops.dwords.clone();

        let status =
            set_option_with_ops(&mut ops, PerformanceOption::DisableCapture, true).unwrap();

        assert!(status.capture_disabled);
        assert_eq!(
            ops.dwords.get(&DwordSetting::AllowAutoGameMode),
            original.get(&DwordSetting::AllowAutoGameMode)
        );
        assert_eq!(
            ops.dwords.get(&DwordSetting::GameBarControllerEnabled),
            original.get(&DwordSetting::GameBarControllerEnabled)
        );
        assert_eq!(ops.power_scheme, BALANCED_SCHEME_GUID);
    }

    #[test]
    fn missing_game_bar_value_is_created_by_immediate_apply() {
        let mut ops = original_ops();
        ops.dwords.remove(&DwordSetting::GameBarControllerEnabled);

        let status =
            set_option_with_ops(&mut ops, PerformanceOption::DisableGameBarController, true)
                .unwrap();

        assert!(status.game_bar_controller_disabled);
        assert_eq!(
            ops.dwords.get(&DwordSetting::GameBarControllerEnabled),
            Some(&0)
        );
    }

    #[test]
    fn failed_pair_write_does_not_restore_the_first_value() {
        let mut ops = original_ops();
        ops.fail_once_on_write = Some(DwordSetting::AppCaptureEnabled);

        let error =
            set_option_with_ops(&mut ops, PerformanceOption::DisableCapture, true).unwrap_err();

        let message = format!("{error:#}");
        assert!(message.contains("不会自动恢复"));
        assert_eq!(ops.dwords.get(&DwordSetting::GameDvrEnabled), Some(&0));
        assert_eq!(ops.dwords.get(&DwordSetting::AppCaptureEnabled), None);
    }

    #[test]
    fn write_noop_is_reported_with_expected_and_actual_values() {
        let mut ops = original_ops();
        ops.ignore_once_on_write = Some(DwordSetting::GameDvrEnabled);

        let error =
            set_option_with_ops(&mut ops, PerformanceOption::DisableCapture, true).unwrap_err();

        let message = format!("{error:#}");
        assert!(message.contains("写入后复检未生效"));
        assert!(message.contains("期望 DWORD 0"));
        assert!(message.contains("实际为 Some(1)"));
        assert_eq!(ops.dwords.get(&DwordSetting::GameDvrEnabled), Some(&1));
    }

    #[test]
    fn disabling_high_performance_selects_balanced_plan() {
        let mut ops = original_ops();
        ops.power_scheme = HIGH_PERFORMANCE_SCHEME_GUID.to_string();

        let status =
            set_option_with_ops(&mut ops, PerformanceOption::HighPerformancePowerPlan, false)
                .unwrap();

        assert!(!status.high_performance_power_plan);
        assert_eq!(ops.power_scheme, BALANCED_SCHEME_GUID);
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
