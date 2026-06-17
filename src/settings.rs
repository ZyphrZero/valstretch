//! 应用设置的持久化（保存到用户配置目录下的 JSON 文件）。

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// VALORANT 安装根目录（程序自动定位其下的 Config）。
    pub config_root: String,
    /// 目标分辨率宽。
    pub width: u32,
    /// 目标分辨率高。
    pub height: u32,
    /// 是否在启动时恢复自动模式。
    pub auto_mode: bool,
    /// 首页视图：0=自动 1=手动。
    pub mode: i32,
    /// 是否显示运行日志。
    pub show_log: bool,
    /// 是否使用暗色主题。
    pub dark_mode: bool,
    /// 是否启用屏幕通知。
    pub notify_enabled: bool,
    /// 通知显示位置：0=右下 1=右上 2=左下 3=左上 4=顶部居中 5=底部居中。
    pub notify_position: i32,
    /// 通知停留时长（秒）。
    pub notify_duration_secs: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            config_root: String::new(),
            // 默认 1440x1080：经典 4:3 拉伸，属标准模式，无需新增自定义分辨率。
            width: 1440,
            height: 1080,
            auto_mode: false,
            mode: 0,
            show_log: false,
            dark_mode: true,
            notify_enabled: true,
            notify_position: 0,
            notify_duration_secs: 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_are_rejected() {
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
            "width": 1440,
            "height": 1080,
            "auto_mode": false,
            "mode": 0,
            "show_log": false,
            "dark_mode": true,
            "notify_enabled": true,
            "notify_position": 0,
            "notify_duration_secs": 3,
            "legacy_field": true
        }"#;

        assert!(serde_json::from_str::<Settings>(json).is_err());
    }

    #[test]
    fn invalid_values_are_rejected() {
        assert!(Settings {
            width: 0,
            ..Settings::default()
        }
        .validate()
        .is_err());
        assert!(Settings {
            height: 16001,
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
            auto_mode: true,
            ..Settings::default()
        }
        .validate()
        .is_err());
    }
}

impl Settings {
    /// 配置文件路径：<config_dir>/valstretch/settings.json
    fn path() -> Result<PathBuf> {
        dirs::config_dir()
            .map(|d| d.join("valstretch").join("settings.json"))
            .context("无法获取用户配置目录")
    }

    /// 读取并校验设置。首次启动无配置文件时使用内置初始值；配置文件一旦存在则必须完整且合法。
    pub fn load() -> Result<Self> {
        let p = Self::path()?;
        if !p.exists() {
            let settings = Self::default();
            settings.validate()?;
            return Ok(settings);
        }

        let s = std::fs::read_to_string(&p)
            .with_context(|| format!("读取设置失败: {}", p.display()))?;
        let settings: Settings = serde_json::from_str(&s)
            .with_context(|| format!("解析设置失败: {}", p.display()))?;
        settings
            .validate()
            .with_context(|| format!("设置文件校验失败: {}", p.display()))?;
        Ok(settings)
    }

    /// 校验配置值。失败时返回错误，不修正、不兼容、不回退。
    pub fn validate(&self) -> Result<()> {
        validate_resolution("width", self.width)?;
        validate_resolution("height", self.height)?;

        if self.mode != 0 && self.mode != 1 {
            bail!("mode 必须是 0（自动）或 1（手动），当前值: {}", self.mode);
        }

        if !(0..=5).contains(&self.notify_position) {
            bail!(
                "notify_position 必须在 0..=5 范围内，当前值: {}",
                self.notify_position
            );
        }

        if !(1..=20).contains(&self.notify_duration_secs) {
            bail!(
                "notify_duration_secs 必须在 1..=20 范围内，当前值: {}",
                self.notify_duration_secs
            );
        }

        if !self.config_root.is_empty() && !Path::new(&self.config_root).is_absolute() {
            bail!("config_root 必须为空或绝对路径，当前值: {}", self.config_root);
        }

        if self.auto_mode && self.config_root.is_empty() {
            bail!("auto_mode 为 true 时 config_root 不能为空");
        }

        Ok(())
    }

    /// 保存设置。保存前先校验，失败时不写入。
    pub fn save(&self) -> Result<()> {
        self.validate()?;

        let p = Self::path()?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建设置目录失败: {}", parent.display()))?;
        }
        let s = serde_json::to_string_pretty(self).context("序列化设置失败")?;
        std::fs::write(&p, s).with_context(|| format!("保存设置失败: {}", p.display()))?;
        Ok(())
    }
}

fn validate_resolution(name: &str, value: u32) -> Result<()> {
    if !(1..=16000).contains(&value) {
        bail!("{name} 必须在 1..=16000 范围内，当前值: {value}");
    }
    Ok(())
}
