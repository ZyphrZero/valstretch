//! 自动监控：后台线程轮询 VALORANT 进程。
//!
//! - 检测到游戏启动（未运行 -> 运行）：备份并改写所有 ini 为拉伸配置，保存当前桌面分辨率并切换到目标分辨率。
//! - 检测到游戏退出（运行 -> 未运行）：从备份还原所有 ini，恢复桌面分辨率。
//! - 监控停止时若仍处于“已应用”状态，会自动做一次还原，避免残留。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::{self, ResolutionConfig};
use crate::display;
use crate::process::{self, ProcessWatcher};
use crate::scaling::{self, ScalingReport};

/// 屏幕分辨率：(宽, 高)。
pub type Res = (u32, u32);

/// 监控所需的配置快照（在开启自动模式时确定）。
#[derive(Debug, Clone)]
pub struct MonitorConfig {
    pub config_root: PathBuf,
    pub width: u32,
    pub height: u32,
    pub poll_interval: Duration,
}

/// 监控过程中向 UI 发送的事件。
#[derive(Debug, Clone)]
pub enum MonitorEvent {
    /// 游戏运行状态变化。
    GameRunning(bool),
    /// 已应用拉伸配置与分辨率。
    Applied {
        files: usize,
        from_res: Res,
        to_res: Res,
    },
    /// 已恢复原始配置与分辨率。
    Restored { res: Res },
    /// 普通日志。
    Log(String),
    /// 错误信息。
    Error(String),
}

/// 后台监控句柄。Drop 时会自动停止线程并触发清理还原。
pub struct Monitor {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Monitor {
    /// 启动监控线程。`cb` 会在监控线程上被调用，调用方需自行切回 UI 线程。
    pub fn start<F>(cfg: MonitorConfig, cb: F) -> Self
    where
        F: Fn(MonitorEvent) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = thread::spawn(move || run_loop(cfg, cb, stop_thread));
        Self {
            stop,
            handle: Some(handle),
        }
    }

    /// 停止监控并等待线程结束（线程退出前会做清理还原）。
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_loop<F>(cfg: MonitorConfig, cb: F, stop: Arc<AtomicBool>)
where
    F: Fn(MonitorEvent),
{
    let mut watcher = ProcessWatcher::new();
    let mut applied = false;
    let mut saved_res: Option<Res> = None;

    cb(MonitorEvent::Log(format!(
        "自动监控已启动，目标分辨率 {}x{}，每 {} 秒检测一次进程 {}",
        cfg.width,
        cfg.height,
        cfg.poll_interval.as_secs().max(1),
        process::VALORANT_PROCESS
    )));

    while !stop.load(Ordering::SeqCst) {
        let running = watcher.is_valorant_running();

        if running && !applied {
            cb(MonitorEvent::GameRunning(true));
            match apply_all(&cfg) {
                Ok((files, from, to)) => {
                    saved_res = Some(from);
                    applied = true;
                    cb(MonitorEvent::Applied {
                        files,
                        from_res: from,
                        to_res: to,
                    });
                    // 自动把 GPU 缩放设为全屏，消除两侧黑边（仅 NVIDIA）。
                    match scaling::apply_fullscreen_scaling() {
                        ScalingReport::Applied(n) => {
                            cb(MonitorEvent::Log(ScalingReport::applied_message(n)))
                        }
                        ScalingReport::NoTargets => {}
                        ScalingReport::Failed(e) => {
                            cb(MonitorEvent::Error(format!("自动设置 GPU 全屏缩放未成功: {e}")))
                        }
                    }
                }
                Err(e) => cb(MonitorEvent::Error(format!("应用拉伸配置失败: {e}"))),
            }
        } else if !running && applied {
            cb(MonitorEvent::GameRunning(false));
            match restore_all(&cfg, saved_res) {
                Ok(res) => {
                    applied = false;
                    saved_res = None;
                    cb(MonitorEvent::Restored { res });
                }
                Err(e) => cb(MonitorEvent::Error(format!("恢复原始配置失败: {e}"))),
            }
        }

        sleep_responsive(cfg.poll_interval, &stop);
    }

    // 退出循环时（用户关闭自动模式或关闭程序）若仍处于已应用状态，做一次清理还原。
    if applied {
        match restore_all(&cfg, saved_res) {
            Ok(res) => cb(MonitorEvent::Restored { res }),
            Err(e) => cb(MonitorEvent::Error(format!("清理还原失败: {e}"))),
        }
    }

    cb(MonitorEvent::Log("自动监控已停止".to_string()));
}

/// 备份并应用拉伸配置 + 切换分辨率。返回（处理的文件数，原分辨率，目标分辨率）。
fn apply_all(cfg: &MonitorConfig) -> anyhow::Result<(usize, Res, Res)> {
    let files = config::find_ini_files(&cfg.config_root);
    let res = ResolutionConfig::new(cfg.width, cfg.height);

    for f in &files {
        config::apply_with_backup(f, &res)?;
    }

    let from = display::get_current_resolution().unwrap_or((0, 0));
    display::set_resolution(cfg.width, cfg.height)?;

    Ok((files.len(), from, (cfg.width, cfg.height)))
}

/// 还原所有 ini 并恢复分辨率。
fn restore_all(cfg: &MonitorConfig, saved_res: Option<Res>) -> anyhow::Result<Res> {
    let files = config::find_ini_files(&cfg.config_root);
    for f in &files {
        config::restore_backup(f)?;
    }

    if let Some((w, h)) = saved_res {
        if w > 0 && h > 0 {
            display::set_resolution(w, h)?;
        }
    }

    Ok(saved_res.unwrap_or((0, 0)))
}

/// 分段睡眠，便于及时响应停止信号。
fn sleep_responsive(total: Duration, stop: &AtomicBool) {
    let step = Duration::from_millis(100);
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::SeqCst) {
        thread::sleep(step);
        waited += step;
    }
}
