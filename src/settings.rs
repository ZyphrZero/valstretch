//! 应用设置的持久化（保存到用户配置目录下的 JSON 文件）。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// VALORANT 安装根目录（程序自动定位其下的 Config）。
    pub config_root: String,
    /// 目标分辨率宽。
    pub width: u32,
    /// 目标分辨率高。
    pub height: u32,
    /// 是否启用屏幕通知。
    #[serde(default = "default_notify_enabled")]
    pub notify_enabled: bool,
    /// 通知显示位置：0=右下 1=右上 2=左下 3=左上 4=顶部居中 5=底部居中。
    #[serde(default = "default_notify_position")]
    pub notify_position: i32,
    /// 通知停留时长（秒）。
    #[serde(default = "default_notify_duration_secs")]
    pub notify_duration_secs: u32,
}

fn default_notify_enabled() -> bool {
    true
}
fn default_notify_position() -> i32 {
    0
}
fn default_notify_duration_secs() -> u32 {
    3
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            config_root: String::new(),
            // 默认 1440x1080：经典 4:3 拉伸，属标准模式，无需新增自定义分辨率。
            width: 1440,
            height: 1080,
            notify_enabled: default_notify_enabled(),
            notify_position: default_notify_position(),
            notify_duration_secs: default_notify_duration_secs(),
        }
    }
}

impl Settings {
    /// 配置文件路径：<config_dir>/valorant-stretched/settings.json
    fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("valorant-stretched").join("settings.json"))
    }

    /// 读取设置，失败时返回默认值。
    pub fn load() -> Self {
        if let Some(p) = Self::path() {
            if let Ok(s) = std::fs::read_to_string(&p) {
                if let Ok(v) = serde_json::from_str::<Settings>(&s) {
                    return v;
                }
            }
        }
        Self::default()
    }

    /// 保存设置（忽略写入错误，仅记录日志）。
    pub fn save(&self) {
        let Some(p) = Self::path() else {
            return;
        };
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match serde_json::to_string_pretty(self) {
            Ok(s) => {
                if let Err(e) = std::fs::write(&p, s) {
                    log::warn!("保存设置失败: {e}");
                }
            }
            Err(e) => log::warn!("序列化设置失败: {e}"),
        }
    }
}
