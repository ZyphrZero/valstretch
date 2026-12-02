//! ValStretch 核心逻辑库。
//!
//! 集中放置与界面解耦的业务逻辑与平台适配，支持关闭 `gui` feature 后跨平台测试：
//! - [`app_paths`] / [`atomic_file`]：应用数据目录定位与原子文件写入
//! - [`config`]：VALORANT 目录发现与 `GameUserSettings.ini` 自动协作
//! - [`display`] / [`display_target`]：桌面显示模式读写与物理显示路径身份映射
//! - [`driver_modes`] / [`driver_mode_hotkeys`]：NVIDIA / AMD 驱动自定义模式目录与快捷键持久化
//! - [`custom_resolution`] / [`scaling`]：NVIDIA 自定义时序与 NVIDIA / AMD 驱动缩放读写
//! - [`monitor_device`] / [`monitor_disable_route`] / [`monitor_disable_auto`]：Monitor PnP 设备与手动/自动恢复事务
//! - [`manual_display_state`]：手动切换前的完整桌面模式快照与恢复
//! - [`process`]：VALORANT 进程与多维度区服识别
//! - [`performance`]：Windows 游戏相关性能设置即时读写
//! - [`sensitivity`]：16:9 → 4:3 与 CS2 ↔ VALORANT 灵敏度换算
//! - [`autostart`] / [`elevation`] / [`settings`] / [`i18n`]：登录自启动、管理员提权、设置与多语言
//! - [`diagnostics`] / [`runtime_log`]：自动诊断追踪、报告导出与日志分发

pub mod app_paths;
pub mod atomic_file;
pub mod autostart;
pub mod config;
pub mod custom_resolution;
pub mod diagnostics;
pub mod display;
pub mod display_target;
pub mod driver_mode_hotkeys;
pub mod driver_modes;
pub mod elevation;
pub mod i18n;
pub mod manual_display_state;
pub mod monitor_device;
pub mod monitor_disable_auto;
pub mod monitor_disable_route;
mod nvcpl;
pub mod performance;
pub mod process;
pub(crate) mod recovery;
pub mod runtime_log;
pub mod scaling;
pub mod sensitivity;
pub mod settings;

#[cfg(windows)]
pub(crate) mod amd_adl;

#[cfg(windows)]
pub(crate) mod amd_adlx;

#[cfg(windows)]
pub(crate) mod nvapi;

#[cfg(test)]
mod ui_contract_tests;
