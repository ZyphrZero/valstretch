//! ValStretch —— VALORANT 真实拉伸分辨率工具核心逻辑库。
//!
//! 这里集中放置与界面无关的逻辑，便于单元测试与跨平台编译：
//! - [`config`]   GameUserSettings.ini 的查找/备份/还原/拉伸改写
//! - [`display`]  桌面分辨率读取与切换
//! - [`display_target`] Windows 显示路径、Monitor 设备与 NVIDIA 输出身份探针
//! - [`process`]  VALORANT 进程检测
//! - [`monitor`]  自动监控线程（启动应用、退出还原）
//! - [`runtime_log`] 终端日志与应用内运行日志的统一分发
//! - [`settings`] 应用设置持久化

pub mod config;
pub mod custom_resolution;
pub mod display;
pub mod display_target;
pub mod driver_modes;
pub mod i18n;
pub mod manual_display_state;
pub mod monitor;
pub mod monitor_device;
pub mod monitor_disable_route;
pub mod process;
pub mod runtime_log;
pub mod scaling;
pub mod settings;

#[cfg(windows)]
pub(crate) mod amd_adl;

#[cfg(windows)]
pub(crate) mod nvapi;
