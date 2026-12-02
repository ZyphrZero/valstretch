//! 应用设置的持久化（保存到用户配置目录下的 JSON 文件）。

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;

use crate::{app_paths, atomic_file};

#[cfg(test)]
use std::path::PathBuf;

/// 设置文件 schema 版本。
///
/// 新增字段不改版本：旧文件缺失的字段取 [`Settings::default`] 中的值，不认识的字段忽略。
/// 只有不兼容的变化（字段改名、改类型或改含义）才递增本版本，并在
/// [`check_schema_version`] 中补上从旧版本升级的迁移步骤和测试。
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

/// 自动模式进程轮询间隔的默认值（毫秒）。
pub const DEFAULT_POLL_INTERVAL_MS: u32 = 250;
/// Monitor 自动路线在引导模式稳定后的默认停留时间（毫秒）。
pub const DEFAULT_MONITOR_AUTO_GUIDE_DELAY_MS: u32 = 3000;
/// Monitor 自动路线引导模式停留时间下限（毫秒）。
pub const MIN_MONITOR_AUTO_GUIDE_DELAY_MS: u32 = 100;
/// Monitor 自动路线引导模式停留时间上限（毫秒）。
pub const MAX_MONITOR_AUTO_GUIDE_DELAY_MS: u32 = 30_000;
/// 屏幕通知默认显示位置：顶部居中。
pub const DEFAULT_NOTIFY_POSITION: i32 = 4;

/// 缺失字段取 `Default` 中的值，未知字段忽略，因此新增字段无需迁移；值是否合法由 `validate()` 判断。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema_version: u32,
    /// 当前选中的 VALORANT 国服游戏目录或国际服配置目录。
    pub config_root: String,
    /// 国服 VALORANT 游戏目录。
    pub config_root_cn: String,
    /// 国际服 VALORANT 本地配置数据目录。
    pub config_root_intl: String,
    /// 高级设置中的当前路径槽：0=国服 1=国际服。
    pub config_region: i32,
    /// 主页手动模式当前操作区服：0=国服 1=国际服。
    pub manual_config_region: i32,
    /// 禁用 Monitor 自动模式最终目标的稳定驱动模式 ID。
    pub monitor_auto_target_mode_id: String,
    /// 1280x882 被游戏窗口稳定采用后，到切换目标模式前的停留时间（毫秒）。
    pub monitor_auto_guide_delay_ms: u32,
    /// 禁用 Monitor 自动路线是否允许维护 VALORANT GameUserSettings.ini。
    pub monitor_auto_modify_cfg: bool,
    /// 自动路线写入的窗口模式：0=全屏，1=全屏窗口（无边框）。
    pub monitor_auto_window_mode: i32,
    /// 自动路线是否写入填充画面设置。
    pub monitor_auto_fill: bool,
    /// 目标分辨率宽。
    pub width: u32,
    /// 目标分辨率高。
    pub height: u32,
    /// 分辨率路线：0=原有 cfg/已有模式路线，1=禁用 Monitor + custom display 路线。
    pub resolution_route: i32,
    /// 是否在启动时恢复自动模式。
    pub auto_mode: bool,
    /// 首页视图：0=自动 1=手动。
    pub mode: i32,
    /// 是否显示运行日志。
    pub show_log: bool,
    /// 是否使用暗色主题。
    pub dark_mode: bool,
    /// 是否播放界面过渡动画。开启时忽略 Windows「动画效果」系统设置；关闭时所有过渡立即完成。
    pub ui_animations: bool,
    /// 界面语言：0=简体中文 1=英文 2=繁中（台湾）3=繁中（香港）4=日语 5=韩语 6=俄语。
    pub language: i32,
    /// 是否写入 Windows 开机自启动项。
    pub launch_at_startup: bool,
    /// 由自启动拉起时是否最小化到托盘。
    pub startup_minimized_to_tray: bool,
    /// 点击关闭按钮时是否最小化到托盘而不是退出。
    pub close_to_tray: bool,
    /// 是否启用屏幕通知。
    pub notify_enabled: bool,
    /// 通知显示位置：0=右下 1=右上 2=左下 3=左上 4=顶部居中 5=底部居中。
    pub notify_position: i32,
    /// 通知停留时长（秒）。
    pub notify_duration_secs: u32,
    /// 自动模式进程轮询间隔（毫秒）。
    pub poll_interval_ms: u32,
    /// NVIDIA 驱动缩放模式下拉框序号：0=纵横比 1=无缩放 2=全屏幕 3=整数缩放。
    pub scaling_method: i32,
    /// NVIDIA 驱动缩放设备下拉框序号：0=GPU 1=屏幕。
    pub scaling_device: i32,
    /// NVIDIA 驱动的游戏/程序缩放模式覆盖状态。
    pub scaling_override: bool,
    /// AMD 缩放模式下拉框序号：0=保持纵横比 1=整个面板 2=居中。
    pub amd_scaling_method: i32,
    /// AMD Software 的 GPU 缩放状态。
    pub amd_gpu_scaling: bool,
    /// AMD Software 的整倍缩放状态。
    pub amd_integer_scaling: bool,
    /// AMD Software 的 HDCP 支持状态。
    pub amd_hdcp: bool,
    /// 是否已阅读并确认使用须知（首次启动展示一次）。
    pub disclaimer_seen: bool,
    /// 主窗口逻辑宽度（用户可拖拽调整并记忆，下限 400）。
    pub window_width: u32,
    /// 主窗口逻辑高度（用户可拖拽调整并记忆；页面切换时以「页面所需高度」为下限）。
    pub window_height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsValidationError {
    ResolutionRange { name: &'static str, value: u32 },
    ResolutionRoute { value: i32 },
    Mode { value: i32 },
    Language { value: i32 },
    ConfigRegion { value: i32 },
    ManualConfigRegion { value: i32 },
    MonitorAutoGuideDelay { value: u32 },
    MonitorAutoWindowMode { value: i32 },
    NotifyPosition { value: i32 },
    NotifyDuration { value: u32 },
    PollInterval { value: u32 },
    ScalingMethod { value: i32 },
    ScalingDevice { value: i32 },
    AmdScalingMethod { value: i32 },
    AbsolutePath { name: &'static str, value: String },
    AutoModeRequiresRegionPath,
    MonitorAutoModeRequiresTarget,
    StartupMinimizedRequiresStartup,
    WindowWidth { value: u32 },
    WindowHeight { value: u32 },
}

impl SettingsValidationError {
    pub fn i18n_key(&self) -> &'static str {
        match self {
            Self::ResolutionRange { .. } => "validation.resolution_range",
            Self::ResolutionRoute { .. } => "validation.resolution_route",
            Self::Mode { .. } => "validation.mode",
            Self::Language { .. } => "validation.language",
            Self::ConfigRegion { .. } => "validation.config_region",
            Self::ManualConfigRegion { .. } => "validation.manual_config_region",
            Self::MonitorAutoGuideDelay { .. } => "validation.monitor_auto_guide_delay",
            Self::MonitorAutoWindowMode { .. } => "validation.monitor_auto_window_mode",
            Self::WindowWidth { .. } => "validation.window_width",
            Self::WindowHeight { .. } => "validation.window_height",
            Self::NotifyPosition { .. } => "validation.notify_position",
            Self::NotifyDuration { .. } => "validation.notify_duration",
            Self::PollInterval { .. } => "validation.poll_interval",
            Self::ScalingMethod { .. } => "validation.scaling_method",
            Self::ScalingDevice { .. } => "validation.scaling_device",
            Self::AmdScalingMethod { .. } => "validation.amd_scaling_method",
            Self::AbsolutePath { .. } => "validation.absolute_path",
            Self::AutoModeRequiresRegionPath => "validation.auto_mode_requires_region_path",
            Self::MonitorAutoModeRequiresTarget => "validation.monitor_auto_mode_requires_target",
            Self::StartupMinimizedRequiresStartup => {
                "validation.startup_minimized_requires_startup"
            }
        }
    }

    pub fn i18n_args(&self) -> Vec<String> {
        match self {
            Self::ResolutionRange { name, value } => vec![name.to_string(), value.to_string()],
            Self::ResolutionRoute { value }
            | Self::Mode { value }
            | Self::Language { value }
            | Self::ConfigRegion { value }
            | Self::ManualConfigRegion { value }
            | Self::NotifyPosition { value }
            | Self::ScalingMethod { value }
            | Self::ScalingDevice { value }
            | Self::AmdScalingMethod { value } => vec![value.to_string()],
            Self::NotifyDuration { value } => vec![value.to_string()],
            Self::PollInterval { value } => vec![value.to_string()],
            Self::MonitorAutoGuideDelay { value } => vec![value.to_string()],
            Self::MonitorAutoWindowMode { value } => vec![value.to_string()],
            Self::WindowWidth { value } => vec![value.to_string()],
            Self::WindowHeight { value } => vec![value.to_string()],
            Self::AbsolutePath { name, value } => vec![name.to_string(), value.clone()],
            Self::AutoModeRequiresRegionPath
            | Self::MonitorAutoModeRequiresTarget
            | Self::StartupMinimizedRequiresStartup => Vec::new(),
        }
    }
}

impl fmt::Display for SettingsValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let args = self.i18n_args();
        if args.is_empty() {
            write!(f, "{}", self.i18n_key())
        } else {
            write!(f, "{}({})", self.i18n_key(), args.join(", "))
        }
    }
}

impl std::error::Error for SettingsValidationError {}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            config_root: String::new(),
            config_root_cn: String::new(),
            config_root_intl: String::new(),
            config_region: 0,
            manual_config_region: 0,
            // 首次升级必须由用户明确选择，不能按旧宽高猜测某个同尺寸模式。
            monitor_auto_target_mode_id: String::new(),
            monitor_auto_guide_delay_ms: DEFAULT_MONITOR_AUTO_GUIDE_DELAY_MS,
            monitor_auto_modify_cfg: true,
            monitor_auto_window_mode: 1,
            monitor_auto_fill: true,
            // 默认 1440x1080：经典 4:3 拉伸，属标准模式，无需新增自定义分辨率。
            width: 1440,
            height: 1080,
            resolution_route: 1,
            auto_mode: false,
            mode: 0,
            show_log: false,
            dark_mode: true,
            ui_animations: true,
            language: default_language(),
            launch_at_startup: false,
            startup_minimized_to_tray: false,
            close_to_tray: false,
            notify_enabled: true,
            notify_position: DEFAULT_NOTIFY_POSITION,
            notify_duration_secs: 3,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            scaling_method: 2,
            scaling_device: 0,
            scaling_override: false,
            amd_scaling_method: 0,
            amd_gpu_scaling: true,
            amd_integer_scaling: false,
            amd_hdcp: true,
            disclaimer_seen: false,
            window_width: 400,
            window_height: 392,
        }
    }
}

impl Settings {
    /// 读取并校验设置。首次启动无文件时才使用内置初始值。
    pub fn load() -> Result<Self> {
        Self::load_from_path(&app_paths::settings_path()?)
    }

    /// 读取设置。缺失字段取默认值、未知字段忽略；值不合法或 schema 不受支持时返回错误且不改写原文件。
    pub fn load_from_path(p: &Path) -> Result<Self> {
        if !p.exists() {
            let settings = Self::default();
            settings.validate()?;
            return Ok(settings);
        }

        let text =
            std::fs::read_to_string(p).with_context(|| format!("读取设置失败: {}", p.display()))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("解析设置失败: {}", p.display()))?;
        check_schema_version(&value)
            .with_context(|| format!("设置文件不受支持: {}", p.display()))?;
        let settings: Settings = serde_json::from_value(value)
            .with_context(|| format!("解析设置失败: {}", p.display()))?;
        settings
            .validate()
            .with_context(|| format!("设置文件校验失败: {}", p.display()))?;
        Ok(settings)
    }

    /// 校验配置值。失败时返回错误，不修正、不回退。
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != SETTINGS_SCHEMA_VERSION {
            bail!(
                "设置 schema 不兼容: expected {}, actual {}",
                SETTINGS_SCHEMA_VERSION,
                self.schema_version
            );
        }
        if self.resolution_route != 0 && self.resolution_route != 1 {
            return Err(SettingsValidationError::ResolutionRoute {
                value: self.resolution_route,
            }
            .into());
        }

        if self.mode != 0 && self.mode != 1 {
            return Err(SettingsValidationError::Mode { value: self.mode }.into());
        }

        if !(0..=6).contains(&self.language) {
            return Err(SettingsValidationError::Language {
                value: self.language,
            }
            .into());
        }

        if self.config_region != 0 && self.config_region != 1 {
            return Err(SettingsValidationError::ConfigRegion {
                value: self.config_region,
            }
            .into());
        }

        if self.manual_config_region != 0 && self.manual_config_region != 1 {
            return Err(SettingsValidationError::ManualConfigRegion {
                value: self.manual_config_region,
            }
            .into());
        }

        if !(0..=5).contains(&self.notify_position) {
            return Err(SettingsValidationError::NotifyPosition {
                value: self.notify_position,
            }
            .into());
        }

        if !(1..=20).contains(&self.notify_duration_secs) {
            return Err(SettingsValidationError::NotifyDuration {
                value: self.notify_duration_secs,
            }
            .into());
        }

        if !(50..=10000).contains(&self.poll_interval_ms) {
            return Err(SettingsValidationError::PollInterval {
                value: self.poll_interval_ms,
            }
            .into());
        }

        if !(MIN_MONITOR_AUTO_GUIDE_DELAY_MS..=MAX_MONITOR_AUTO_GUIDE_DELAY_MS)
            .contains(&self.monitor_auto_guide_delay_ms)
        {
            return Err(SettingsValidationError::MonitorAutoGuideDelay {
                value: self.monitor_auto_guide_delay_ms,
            }
            .into());
        }

        if !(0..=1).contains(&self.monitor_auto_window_mode) {
            return Err(SettingsValidationError::MonitorAutoWindowMode {
                value: self.monitor_auto_window_mode,
            }
            .into());
        }

        if !(0..=3).contains(&self.scaling_method) {
            return Err(SettingsValidationError::ScalingMethod {
                value: self.scaling_method,
            }
            .into());
        }

        if !(0..=1).contains(&self.scaling_device) {
            return Err(SettingsValidationError::ScalingDevice {
                value: self.scaling_device,
            }
            .into());
        }

        if !(400..=3840).contains(&self.window_width) {
            return Err(SettingsValidationError::WindowWidth {
                value: self.window_width,
            }
            .into());
        }

        if !(392..=2160).contains(&self.window_height) {
            return Err(SettingsValidationError::WindowHeight {
                value: self.window_height,
            }
            .into());
        }

        if !(0..=2).contains(&self.amd_scaling_method) {
            return Err(SettingsValidationError::AmdScalingMethod {
                value: self.amd_scaling_method,
            }
            .into());
        }

        validate_optional_absolute_path("config_root", &self.config_root)?;
        validate_optional_absolute_path("config_root_cn", &self.config_root_cn)?;
        validate_optional_absolute_path("config_root_intl", &self.config_root_intl)?;
        if self.monitor_auto_target_mode_id.len() > 128
            || self
                .monitor_auto_target_mode_id
                .chars()
                .any(char::is_control)
        {
            bail!("monitor_auto_target_mode_id 格式无效");
        }

        if self.resolution_route == 0 {
            validate_resolution("width", self.width)?;
            validate_resolution("height", self.height)?;
            if self.auto_mode
                && self.config_root.is_empty()
                && self.config_root_cn.is_empty()
                && self.config_root_intl.is_empty()
            {
                return Err(SettingsValidationError::AutoModeRequiresRegionPath.into());
            }
        } else if self.auto_mode {
            if self.mode != 0 {
                bail!("禁用 Monitor 自动模式开启时首页必须处于自动视图");
            }
            if self.monitor_auto_target_mode_id.is_empty() {
                return Err(SettingsValidationError::MonitorAutoModeRequiresTarget.into());
            }
        }

        if self.startup_minimized_to_tray && !self.launch_at_startup {
            return Err(SettingsValidationError::StartupMinimizedRequiresStartup.into());
        }

        Ok(())
    }

    /// 保存设置。保存前先校验，失败时不写入。
    pub fn save(&self) -> Result<()> {
        self.save_to_path(&app_paths::settings_path()?)
    }

    pub fn save_to_path(&self, p: &Path) -> Result<()> {
        self.validate()?;
        atomic_file::write_json(p, self).with_context(|| format!("保存设置失败: {}", p.display()))
    }
}

/// 检查设置文件的 schema 版本。
///
/// 缺少版本号的文件来自 0.5 之前，字段含义不同，拒绝加载；比当前程序更新的版本也拒绝加载并
/// 提示升级，原文件保持不变。将来出现不兼容变化、递增 [`SETTINGS_SCHEMA_VERSION`] 时，
/// 在这里把旧版本 JSON 迁移到新格式。
fn check_schema_version(value: &serde_json::Value) -> Result<()> {
    let version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .context("设置缺少整数 schema_version")?;
    if version > u64::from(SETTINGS_SCHEMA_VERSION) {
        bail!(
            "设置文件来自更新版本的 ValStretch（schema {version}，当前程序支持到 {SETTINGS_SCHEMA_VERSION}）；请升级 ValStretch 后重新启动，原文件保持不变"
        );
    }
    if version != u64::from(SETTINGS_SCHEMA_VERSION) {
        bail!("不支持的设置 schema_version {version}");
    }
    Ok(())
}

#[cfg(test)]
fn temp_settings_dir(tag: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("valstretch-settings-{tag}-{stamp}"))
}

fn validate_optional_absolute_path(name: &'static str, value: &str) -> Result<()> {
    if !value.is_empty() && !Path::new(value).is_absolute() {
        return Err(SettingsValidationError::AbsolutePath {
            name,
            value: value.to_string(),
        }
        .into());
    }
    Ok(())
}

fn validate_resolution(name: &'static str, value: u32) -> Result<()> {
    if !(1..=16000).contains(&value) {
        return Err(SettingsValidationError::ResolutionRange { name, value }.into());
    }
    Ok(())
}

fn default_language() -> i32 {
    system_language_index()
}

#[cfg(windows)]
fn system_language_index() -> i32 {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;

    language_index_from_windows_lang_id(unsafe { GetUserDefaultUILanguage() })
}

#[cfg(any(windows, test))]
fn language_index_from_windows_lang_id(lang_id: u16) -> i32 {
    match lang_id {
        0x0804 | 0x1004 => 0,
        0x0404 => 2,
        0x0c04 | 0x1404 => 3,
        0x0411 => 4,
        0x0412 => 5,
        0x0419 => 6,
        _ => 1,
    }
}

#[cfg(not(windows))]
fn system_language_index() -> i32 {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
        .map_or(1, |locale| language_index_from_locale(&locale))
}

#[cfg(any(not(windows), test))]
fn language_index_from_locale(locale: &str) -> i32 {
    let normalized = locale
        .split(['.', '@'])
        .next()
        .unwrap_or(locale)
        .trim()
        .to_ascii_lowercase()
        .replace('_', "-");

    match normalized.as_str() {
        "zh" | "zh-cn" | "zh-sg" | "zh-hans" | "zh-hans-cn" | "zh-hans-sg" => 0,
        "zh-tw" | "zh-hant" | "zh-hant-tw" => 2,
        "zh-hk" | "zh-mo" | "zh-hant-hk" | "zh-hant-mo" => 3,
        _ => match normalized.split('-').next() {
            Some("ja") => 4,
            Some("ko") => 5,
            Some("ru") => 6,
            _ => 1,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_defaults_and_keep_saved_values() {
        let dir = temp_settings_dir("missing-fields");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // 旧版本写出的文件：没有后来新增的字段（例如 ui_animations）。
        let original = r#"{
            "schema_version": 1,
            "dark_mode": false,
            "close_to_tray": true,
            "notify_duration_secs": 7
        }"#;
        std::fs::write(&path, original).unwrap();

        let loaded = Settings::load_from_path(&path).unwrap();

        assert!(!loaded.dark_mode);
        assert!(loaded.close_to_tray);
        assert_eq!(loaded.notify_duration_secs, 7);
        assert_eq!(loaded.ui_animations, Settings::default().ui_animations);
        assert_eq!(
            loaded.resolution_route,
            Settings::default().resolution_route
        );
        // 加载不改写文件；下次保存设置时才写出完整字段。
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removed_settings_are_ignored_and_dropped_on_save() {
        let dir = temp_settings_dir("removed-settings");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut value = serde_json::to_value(Settings {
            close_to_tray: true,
            ..Settings::default()
        })
        .unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.insert("borderless_window".into(), false.into());
        obj.insert("monitor_auto_region".into(), 1.into());
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();

        let loaded = Settings::load_from_path(&path).unwrap();

        assert!(loaded.close_to_tray);
        loaded.save_to_path(&path).unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(written.get("borderless_window").is_none());
        assert!(written.get("monitor_auto_region").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_without_schema_version_are_rejected_without_rewriting() {
        let dir = temp_settings_dir("no-schema");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let original = r#"{
            "config_root": "F:\\Riot Games\\VALORANT",
            "width": 1280,
            "height": 960
        }"#;
        std::fs::write(&path, original).unwrap();

        assert!(Settings::load_from_path(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_language_is_supported() {
        assert!((0..=6).contains(&default_language()));
    }

    #[test]
    fn locale_names_map_to_supported_languages() {
        assert_eq!(language_index_from_locale("zh_CN.UTF-8"), 0);
        assert_eq!(language_index_from_locale("en-US"), 1);
        assert_eq!(language_index_from_locale("zh-TW"), 2);
        assert_eq!(language_index_from_locale("zh_Hant_HK"), 3);
        assert_eq!(language_index_from_locale("ja_JP"), 4);
        assert_eq!(language_index_from_locale("ko_KR"), 5);
        assert_eq!(language_index_from_locale("ru_RU.UTF-8"), 6);
    }

    #[test]
    fn windows_language_ids_map_to_supported_languages() {
        assert_eq!(language_index_from_windows_lang_id(0x0804), 0);
        assert_eq!(language_index_from_windows_lang_id(0x0409), 1);
        assert_eq!(language_index_from_windows_lang_id(0x0404), 2);
        assert_eq!(language_index_from_windows_lang_id(0x0c04), 3);
        assert_eq!(language_index_from_windows_lang_id(0x0411), 4);
        assert_eq!(language_index_from_windows_lang_id(0x0412), 5);
        assert_eq!(language_index_from_windows_lang_id(0x0419), 6);
    }

    #[test]
    fn screen_notifications_default_to_top_center() {
        assert_eq!(Settings::default().notify_position, 4);
    }

    #[test]
    fn disable_monitor_route_is_the_default() {
        assert_eq!(Settings::default().resolution_route, 1);
    }

    #[test]
    fn deserialize_fills_missing_fields_from_defaults_and_ignores_unknown_ones() {
        let json = r#"{
            "schema_version": 1,
            "width": 1280,
            "height": 960,
            "legacy_field": true
        }"#;

        let settings = serde_json::from_str::<Settings>(json).unwrap();

        assert_eq!(
            settings,
            Settings {
                width: 1280,
                height: 960,
                ..Settings::default()
            }
        );
    }

    #[test]
    fn null_fields_are_rejected_by_load() {
        let dir = temp_settings_dir("null");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{
            "schema_version": 1,
            "config_root": "",
            "width": 1440,
            "height": 1080,
            "auto_mode": false,
            "mode": 0,
            "show_log": false,
            "dark_mode": true,
            "launch_at_startup": null,
            "startup_minimized_to_tray": false,
            "close_to_tray": false,
            "notify_enabled": true,
            "notify_position": 0,
            "notify_duration_secs": 3
        }"#,
        )
        .unwrap();

        assert!(Settings::load_from_path(&path).is_err());
    }

    #[test]
    fn invalid_values_are_rejected() {
        assert!(Settings {
            width: 0,
            resolution_route: 0,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            height: 16001,
            resolution_route: 0,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            resolution_route: 2,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            mode: 2,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            language: 7,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            config_region: 2,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            manual_config_region: 2,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            monitor_auto_window_mode: -1,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            monitor_auto_window_mode: 2,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            notify_position: 6,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            notify_duration_secs: 0,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            poll_interval_ms: 0,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            poll_interval_ms: 10001,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            monitor_auto_guide_delay_ms: MIN_MONITOR_AUTO_GUIDE_DELAY_MS - 1,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            monitor_auto_guide_delay_ms: MAX_MONITOR_AUTO_GUIDE_DELAY_MS + 1,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            scaling_method: 4,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            scaling_device: 2,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            amd_scaling_method: 3,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            auto_mode: true,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            startup_minimized_to_tray: true,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            config_root_cn: "Riot Games\\VALORANT".to_string(),
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            window_width: 399,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            window_width: 3841,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            window_height: 391,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            window_height: 2161,
            ..Settings::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn window_size_defaults_are_valid() {
        let settings = Settings::default();
        assert_eq!(settings.window_width, 400);
        assert_eq!(settings.window_height, 392);
        settings.validate().unwrap();
    }

    #[test]
    fn monitor_auto_cfg_defaults_are_explicit() {
        let settings = Settings::default();
        assert!(settings.monitor_auto_modify_cfg);
        assert_eq!(settings.monitor_auto_window_mode, 1);
        assert!(settings.monitor_auto_fill);
        settings.validate().unwrap();
    }

    #[test]
    fn auto_mode_allows_empty_current_root_when_region_root_exists() {
        assert!(Settings {
            config_root_cn: "C:\\Tencent Games\\VALORANT\\live".to_string(),
            auto_mode: true,
            resolution_route: 0,
            ..Settings::default()
        }
        .validate()
        .is_ok());
    }

    #[test]
    fn monitor_route_supports_manual_and_auto_with_stable_target_id() {
        let absolute = temp_settings_dir("monitor-route-config")
            .display()
            .to_string();
        assert!(Settings {
            resolution_route: 1,
            mode: 1,
            config_root: absolute.clone(),
            config_root_cn: absolute.clone(),
            config_root_intl: absolute.clone(),
            width: 0,
            height: 0,
            ..Settings::default()
        }
        .validate()
        .is_ok());

        assert!(Settings {
            resolution_route: 1,
            mode: 1,
            config_root: "not-an-absolute-path".to_string(),
            ..Settings::default()
        }
        .validate()
        .is_err());

        assert!(Settings {
            resolution_route: 1,
            mode: 0,
            config_root_cn: absolute.clone(),
            monitor_auto_target_mode_id: "nvidia-0123456789abcdef".to_string(),
            ..Settings::default()
        }
        .validate()
        .is_ok());
        assert!(Settings {
            resolution_route: 1,
            mode: 0,
            auto_mode: true,
            config_root_cn: absolute.clone(),
            monitor_auto_target_mode_id: "nvidia-0123456789abcdef".to_string(),
            ..Settings::default()
        }
        .validate()
        .is_ok());
        assert!(Settings {
            resolution_route: 1,
            mode: 0,
            auto_mode: true,
            config_root_intl: absolute.clone(),
            monitor_auto_target_mode_id: "nvidia-0123456789abcdef".to_string(),
            ..Settings::default()
        }
        .validate()
        .is_ok());
        assert!(Settings {
            resolution_route: 1,
            mode: 0,
            auto_mode: true,
            monitor_auto_target_mode_id: "nvidia-0123456789abcdef".to_string(),
            ..Settings::default()
        }
        .validate()
        .is_ok());
        assert!(Settings {
            resolution_route: 1,
            mode: 0,
            auto_mode: true,
            config_root_cn: absolute,
            monitor_auto_target_mode_id: String::new(),
            ..Settings::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn monitor_auto_target_id_round_trips_without_dimension_fallback() {
        let dir = temp_settings_dir("monitor-auto-target");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let settings = Settings {
            resolution_route: 1,
            mode: 0,
            monitor_auto_target_mode_id: "existing-fedcba9876543210".to_string(),
            monitor_auto_guide_delay_ms: 2300,
            ..Settings::default()
        };
        settings.save_to_path(&path).unwrap();

        let loaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(
            loaded.monitor_auto_target_mode_id,
            "existing-fedcba9876543210"
        );
        assert_eq!(loaded.monitor_auto_guide_delay_ms, 2300);
    }

    #[test]
    fn auto_mode_without_a_saved_target_is_rejected_without_rewriting() {
        let dir = temp_settings_dir("monitor-auto-upgrade");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut value = serde_json::to_value(Settings {
            config_root_cn: dir.display().to_string(),
            resolution_route: 1,
            auto_mode: true,
            mode: 0,
            monitor_auto_target_mode_id: "nvidia-0123456789abcdef".to_string(),
            ..Settings::default()
        })
        .unwrap();
        // 缺失的目标 ID 取默认空值，自动模式随之违反交叉约束；不能按旧宽高猜测目标。
        value
            .as_object_mut()
            .unwrap()
            .remove("monitor_auto_target_mode_id");
        std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        let original = std::fs::read_to_string(&path).unwrap();
        assert!(Settings::load_from_path(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_saved_before_ui_animations_existed_enable_animations() {
        let mut value = serde_json::to_value(Settings {
            dark_mode: false,
            ..Settings::default()
        })
        .unwrap();
        value.as_object_mut().unwrap().remove("ui_animations");

        let settings = serde_json::from_value::<Settings>(value).unwrap();

        assert!(settings.ui_animations);
        assert!(!settings.dark_mode);
        settings.validate().unwrap();
    }

    #[test]
    fn newer_schema_settings_are_rejected_without_rewriting() {
        let dir = temp_settings_dir("newer-schema");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value["schema_version"] = serde_json::json!(SETTINGS_SCHEMA_VERSION + 1);
        std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
        let original = std::fs::read_to_string(&path).unwrap();

        let error = format!("{:#}", Settings::load_from_path(&path).unwrap_err());

        assert!(error.contains("请升级 ValStretch"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_values_in_a_partial_file_are_rejected_without_rewriting() {
        let dir = temp_settings_dir("invalid-partial");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let original = r#"{ "schema_version": 1, "notify_duration_secs": 0 }"#;
        std::fs::write(&path, original).unwrap();

        assert!(Settings::load_from_path(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrongly_typed_fields_are_rejected() {
        let json = r#"{ "schema_version": 1, "close_to_tray": "yes" }"#;

        assert!(serde_json::from_str::<Settings>(json).is_err());
    }
}
