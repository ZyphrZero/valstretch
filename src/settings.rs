//! 应用设置的持久化（保存到用户配置目录下的 JSON 文件）。

use anyhow::{bail, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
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
    /// 旧版 Monitor 自动区服记录。字段保留在严格设置 schema 中，运行时不再使用。
    pub monitor_auto_region: i32,
    /// 禁用 Monitor 自动模式最终目标的稳定驱动模式 ID。
    pub monitor_auto_target_mode_id: String,
    /// 1280x882 被游戏窗口稳定采用后，到切换目标模式前的停留时间（毫秒）。
    pub monitor_auto_guide_delay_ms: u32,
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
    /// NVIDIA App 缩放模式下拉框序号：0=纵横比 1=无缩放 2=全屏幕 3=整数缩放。
    pub scaling_method: i32,
    /// NVIDIA App 缩放设备下拉框序号：0=GPU 1=屏幕。
    pub scaling_device: i32,
    /// NVIDIA App 的游戏/程序缩放模式覆盖状态。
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsValidationError {
    ResolutionRange { name: &'static str, value: u32 },
    ResolutionRoute { value: i32 },
    Mode { value: i32 },
    Language { value: i32 },
    ConfigRegion { value: i32 },
    ManualConfigRegion { value: i32 },
    MonitorAutoRegion { value: i32 },
    MonitorAutoGuideDelay { value: u32 },
    NotifyPosition { value: i32 },
    NotifyDuration { value: u32 },
    PollInterval { value: u32 },
    ScalingMethod { value: i32 },
    ScalingDevice { value: i32 },
    AmdScalingMethod { value: i32 },
    AbsolutePath { name: &'static str, value: String },
    AutoModeRequiresRegionPath,
    MonitorAutoModeRequiresRegionPath,
    MonitorAutoModeRequiresTarget,
    StartupMinimizedRequiresStartup,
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
            Self::MonitorAutoRegion { .. } => "validation.monitor_auto_region",
            Self::MonitorAutoGuideDelay { .. } => "validation.monitor_auto_guide_delay",
            Self::NotifyPosition { .. } => "validation.notify_position",
            Self::NotifyDuration { .. } => "validation.notify_duration",
            Self::PollInterval { .. } => "validation.poll_interval",
            Self::ScalingMethod { .. } => "validation.scaling_method",
            Self::ScalingDevice { .. } => "validation.scaling_device",
            Self::AmdScalingMethod { .. } => "validation.amd_scaling_method",
            Self::AbsolutePath { .. } => "validation.absolute_path",
            Self::AutoModeRequiresRegionPath => "validation.auto_mode_requires_region_path",
            Self::MonitorAutoModeRequiresRegionPath => {
                "validation.monitor_auto_mode_requires_region_path"
            }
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
            | Self::MonitorAutoRegion { value }
            | Self::NotifyPosition { value }
            | Self::ScalingMethod { value }
            | Self::ScalingDevice { value }
            | Self::AmdScalingMethod { value } => vec![value.to_string()],
            Self::NotifyDuration { value } => vec![value.to_string()],
            Self::PollInterval { value } => vec![value.to_string()],
            Self::MonitorAutoGuideDelay { value } => vec![value.to_string()],
            Self::AbsolutePath { name, value } => vec![name.to_string(), value.clone()],
            Self::AutoModeRequiresRegionPath
            | Self::MonitorAutoModeRequiresRegionPath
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
            config_root: String::new(),
            config_root_cn: String::new(),
            config_root_intl: String::new(),
            config_region: 0,
            manual_config_region: 0,
            monitor_auto_region: 0,
            // 首次升级必须由用户明确选择，不能按旧宽高猜测某个同尺寸模式。
            monitor_auto_target_mode_id: String::new(),
            monitor_auto_guide_delay_ms: DEFAULT_MONITOR_AUTO_GUIDE_DELAY_MS,
            // 默认 1440x1080：经典 4:3 拉伸，属标准模式，无需新增自定义分辨率。
            width: 1440,
            height: 1080,
            resolution_route: 1,
            auto_mode: false,
            mode: 0,
            show_log: false,
            dark_mode: true,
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
        }
    }
}

impl Settings {
    /// 配置文件路径：<config_dir>/valstretch/settings.json
    fn path() -> Result<PathBuf> {
        dirs::config_dir()
            .map(|d| d.join("valstretch").join("settings.json"))
            .context("无法获取用户配置目录")
    }

    /// 读取并校验设置。
    ///
    /// 首次启动无配置文件时使用内置初始值。
    /// 若配置文件存在但缺少新字段，会用默认值补齐并回写到磁盘。
    pub fn load() -> Result<Self> {
        let p = Self::path()?;
        Self::load_from_path(&p)
    }

    fn load_from_path(p: &Path) -> Result<Self> {
        if !p.exists() {
            let settings = Self::default();
            settings.validate()?;
            return Ok(settings);
        }

        let s =
            std::fs::read_to_string(p).with_context(|| format!("读取设置失败: {}", p.display()))?;
        let mut value: serde_json::Value =
            serde_json::from_str(&s).with_context(|| format!("解析设置失败: {}", p.display()))?;
        let obj = value
            .as_object_mut()
            .with_context(|| format!("设置文件必须是 JSON 对象: {}", p.display()))?;
        let removed_borderless_window = obj.remove("borderless_window").is_some();
        reject_unknown_fields(obj)?;

        let mut repaired = removed_borderless_window;
        if removed_borderless_window {
            log::info!("已从设置文件删除废弃的 borderless_window 字段，主窗口现固定使用无边框模式");
        }
        let mut settings = Settings {
            config_root: load_field(obj, "config_root", String::new(), &mut repaired)?,
            config_root_cn: load_field(obj, "config_root_cn", String::new(), &mut repaired)?,
            config_root_intl: load_field(obj, "config_root_intl", String::new(), &mut repaired)?,
            config_region: load_field(obj, "config_region", 0, &mut repaired)?,
            manual_config_region: load_field(obj, "manual_config_region", 0, &mut repaired)?,
            monitor_auto_region: load_field(obj, "monitor_auto_region", 0, &mut repaired)?,
            monitor_auto_target_mode_id: load_field(
                obj,
                "monitor_auto_target_mode_id",
                String::new(),
                &mut repaired,
            )?,
            monitor_auto_guide_delay_ms: load_field(
                obj,
                "monitor_auto_guide_delay_ms",
                DEFAULT_MONITOR_AUTO_GUIDE_DELAY_MS,
                &mut repaired,
            )?,
            width: load_field(obj, "width", 1440, &mut repaired)?,
            height: load_field(obj, "height", 1080, &mut repaired)?,
            resolution_route: load_field(obj, "resolution_route", 1, &mut repaired)?,
            auto_mode: load_field(obj, "auto_mode", false, &mut repaired)?,
            mode: load_field(obj, "mode", 0, &mut repaired)?,
            show_log: load_field(obj, "show_log", false, &mut repaired)?,
            dark_mode: load_field(obj, "dark_mode", true, &mut repaired)?,
            language: load_field(obj, "language", default_language(), &mut repaired)?,
            launch_at_startup: load_field(obj, "launch_at_startup", false, &mut repaired)?,
            startup_minimized_to_tray: load_field(
                obj,
                "startup_minimized_to_tray",
                false,
                &mut repaired,
            )?,
            close_to_tray: load_field(obj, "close_to_tray", false, &mut repaired)?,
            notify_enabled: load_field(obj, "notify_enabled", true, &mut repaired)?,
            notify_position: load_field(
                obj,
                "notify_position",
                DEFAULT_NOTIFY_POSITION,
                &mut repaired,
            )?,
            notify_duration_secs: load_field(obj, "notify_duration_secs", 3, &mut repaired)?,
            poll_interval_ms: load_field(
                obj,
                "poll_interval_ms",
                DEFAULT_POLL_INTERVAL_MS,
                &mut repaired,
            )?,
            scaling_method: load_field(obj, "scaling_method", 2, &mut repaired)?,
            scaling_device: load_field(obj, "scaling_device", 0, &mut repaired)?,
            scaling_override: load_field(obj, "scaling_override", false, &mut repaired)?,
            amd_scaling_method: load_field(obj, "amd_scaling_method", 0, &mut repaired)?,
            amd_gpu_scaling: load_field(obj, "amd_gpu_scaling", true, &mut repaired)?,
            amd_integer_scaling: load_field(obj, "amd_integer_scaling", false, &mut repaired)?,
            amd_hdcp: load_field(obj, "amd_hdcp", true, &mut repaired)?,
            disclaimer_seen: load_field(obj, "disclaimer_seen", false, &mut repaired)?,
        };
        if settings.resolution_route == 1
            && settings.auto_mode
            && (settings.mode != 0
                || (settings.config_root_cn.is_empty() && settings.config_root_intl.is_empty())
                || settings.monitor_auto_target_mode_id.is_empty())
        {
            settings.auto_mode = false;
            repaired = true;
            log::info!("Monitor 自动模式设置缺少完整前置字段，已关闭并等待用户重新开启");
        }
        settings
            .validate()
            .with_context(|| format!("设置文件校验失败: {}", p.display()))?;

        if repaired {
            if let Err(e) = settings.save_to_path(p) {
                log::warn!("自动修复设置文件失败: {e:#}");
            }
        }

        Ok(settings)
    }

    /// 校验配置值。失败时返回错误，不修正、不兼容、不回退。
    pub fn validate(&self) -> Result<()> {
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

        if self.monitor_auto_region != 0 && self.monitor_auto_region != 1 {
            return Err(SettingsValidationError::MonitorAutoRegion {
                value: self.monitor_auto_region,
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
            if self.config_root_cn.is_empty() && self.config_root_intl.is_empty() {
                return Err(SettingsValidationError::MonitorAutoModeRequiresRegionPath.into());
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
        let p = Self::path()?;
        self.save_to_path(&p)
    }

    fn save_to_path(&self, p: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建设置目录失败: {}", parent.display()))?;
        }
        let s = serde_json::to_string_pretty(self).context("序列化设置失败")?;
        std::fs::write(p, s).with_context(|| format!("保存设置失败: {}", p.display()))?;
        Ok(())
    }
}

fn reject_unknown_fields(obj: &serde_json::Map<String, serde_json::Value>) -> Result<()> {
    const ALLOWED_FIELDS: &[&str] = &[
        "config_root",
        "config_root_cn",
        "config_root_intl",
        "config_region",
        "manual_config_region",
        "monitor_auto_region",
        "monitor_auto_target_mode_id",
        "monitor_auto_guide_delay_ms",
        "width",
        "height",
        "resolution_route",
        "auto_mode",
        "mode",
        "show_log",
        "dark_mode",
        "language",
        "launch_at_startup",
        "startup_minimized_to_tray",
        "close_to_tray",
        "notify_enabled",
        "notify_position",
        "notify_duration_secs",
        "poll_interval_ms",
        "scaling_method",
        "scaling_device",
        "scaling_override",
        "amd_scaling_method",
        "amd_gpu_scaling",
        "amd_integer_scaling",
        "amd_hdcp",
        "disclaimer_seen",
    ];

    for key in obj.keys() {
        if !ALLOWED_FIELDS.contains(&key.as_str()) {
            bail!("设置文件包含未知字段: {key}");
        }
    }

    Ok(())
}

fn load_field<T>(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    default: T,
    repaired: &mut bool,
) -> Result<T>
where
    T: DeserializeOwned,
{
    match obj.get(key) {
        Some(serde_json::Value::Null) => bail!("{key} 不能为 null"),
        Some(value) => {
            let parsed: T = serde_json::from_value(value.clone())
                .with_context(|| format!("{key} 类型不正确"))?;
            Ok(parsed)
        }
        None => {
            *repaired = true;
            Ok(default)
        }
    }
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
    fn missing_fields_are_repaired_by_load() {
        let dir = temp_settings_dir("repair");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{
            "config_root": "F:\\Riot Games\\VALORANT",
            "width": 1280,
            "height": 960,
            "auto_mode": false,
            "mode": 0,
            "show_log": false,
            "dark_mode": false,
            "notify_enabled": true,
            "notify_duration_secs": 3
        }"#,
        )
        .unwrap();

        let settings = Settings::load_from_path(&path).unwrap();
        assert_eq!(settings.config_root_cn, "");
        assert_eq!(settings.config_root_intl, "");
        assert_eq!(settings.config_region, 0);
        assert_eq!(settings.manual_config_region, 0);
        assert_eq!(settings.monitor_auto_region, 0);
        assert_eq!(settings.monitor_auto_target_mode_id, "");
        assert_eq!(
            settings.monitor_auto_guide_delay_ms,
            DEFAULT_MONITOR_AUTO_GUIDE_DELAY_MS
        );
        assert!(!settings.launch_at_startup);
        assert!(!settings.startup_minimized_to_tray);
        assert!(!settings.close_to_tray);
        assert_eq!(settings.language, default_language());
        assert_eq!(settings.scaling_method, 2);
        assert_eq!(settings.scaling_device, 0);
        assert!(!settings.scaling_override);
        assert_eq!(settings.amd_scaling_method, 0);
        assert!(settings.amd_gpu_scaling);
        assert!(!settings.amd_integer_scaling);
        assert!(settings.amd_hdcp);
        assert_eq!(settings.resolution_route, 1);
        assert_eq!(settings.notify_position, 4);

        let repaired = std::fs::read_to_string(&path).unwrap();
        let saved: Settings = serde_json::from_str(&repaired).unwrap();
        assert_eq!(saved, settings);
    }

    #[test]
    fn removed_borderless_setting_is_deleted_during_load() {
        let dir = temp_settings_dir("removed-borderless");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("borderless_window".into(), false.into());
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();

        let settings = Settings::load_from_path(&path).unwrap();
        let rewritten: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_eq!(settings, Settings::default());
        assert!(!rewritten
            .as_object()
            .unwrap()
            .contains_key("borderless_window"));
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
    fn missing_fields_are_still_rejected_by_raw_deserialize() {
        let json = r#"{
            "config_root": "F:\\Riot Games\\VALORANT",
            "width": 1280,
            "height": 960
        }"#;

        assert!(serde_json::from_str::<Settings>(json).is_err());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let json = r#"{
            "config_root": "",
            "config_root_cn": "",
            "config_root_intl": "",
            "config_region": 0,
            "manual_config_region": 0,
            "width": 1440,
            "height": 1080,
            "auto_mode": false,
            "mode": 0,
            "show_log": false,
            "dark_mode": true,
            "language": 0,
            "launch_at_startup": false,
            "startup_minimized_to_tray": false,
            "close_to_tray": false,
            "notify_enabled": true,
            "notify_position": 0,
            "notify_duration_secs": 3,
            "legacy_field": true
        }"#;

        assert!(serde_json::from_str::<Settings>(json).is_err());
    }

    #[test]
    fn null_fields_are_rejected_by_load() {
        let dir = temp_settings_dir("null");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{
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
            monitor_auto_region: 2,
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
            monitor_auto_region: 0,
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
            monitor_auto_region: 1,
            monitor_auto_target_mode_id: "existing-fedcba9876543210".to_string(),
            monitor_auto_guide_delay_ms: 2300,
            ..Settings::default()
        };
        settings.save_to_path(&path).unwrap();

        let loaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(loaded.monitor_auto_region, 1);
        assert_eq!(
            loaded.monitor_auto_target_mode_id,
            "existing-fedcba9876543210"
        );
        assert_eq!(loaded.monitor_auto_guide_delay_ms, 2300);
    }

    #[test]
    fn upgraded_monitor_auto_without_target_is_disabled_and_rewritten() {
        let dir = temp_settings_dir("monitor-auto-upgrade");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut value = serde_json::to_value(Settings {
            config_root_cn: dir.display().to_string(),
            resolution_route: 1,
            auto_mode: true,
            mode: 0,
            monitor_auto_region: 0,
            monitor_auto_target_mode_id: "nvidia-0123456789abcdef".to_string(),
            ..Settings::default()
        })
        .unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("monitor_auto_target_mode_id");
        std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        let loaded = Settings::load_from_path(&path).unwrap();
        assert!(!loaded.auto_mode);
        assert!(loaded.monitor_auto_target_mode_id.is_empty());

        let rewritten: Settings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rewritten, loaded);
    }
}
