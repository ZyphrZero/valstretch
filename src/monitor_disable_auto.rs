//! 禁用 Monitor 路线专用的 VALORANT 自动监控。
//!
//! 与 `monitor.rs` 的原 cfg/ini 自动流程并列存在。本模块只观察游戏进程，并调用
//! `monitor_disable_route` 应用/恢复显示事务，不定位或改写任何游戏配置文件。

use crate::monitor_disable_route::{self, ActiveMonitorDisableRoute};
use crate::process::{ProcessWatcher, VALORANT_PROCESS};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct MonitorDisableAutoConfig {
    pub width: u32,
    pub height: u32,
    pub poll_interval: Duration,
}

#[derive(Debug, Clone)]
pub enum MonitorDisableAutoEvent {
    Started {
        width: u32,
        height: u32,
        poll_interval: Duration,
    },
    Stopped,
    GameRunning(bool),
    Applied {
        from: (u32, u32),
        to: (u32, u32),
    },
    Restored {
        resolution: (u32, u32),
    },
    Error(String),
}

pub struct MonitorDisableAutoMonitor {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MonitorDisableAutoMonitor {
    pub fn start<F>(config: MonitorDisableAutoConfig, callback: F) -> Self
    where
        F: Fn(MonitorDisableAutoEvent) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = thread::spawn(move || run_loop(config, callback, stop_thread));
        Self {
            stop,
            handle: Some(handle),
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MonitorDisableAutoMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_loop<F>(config: MonitorDisableAutoConfig, callback: F, stop: Arc<AtomicBool>)
where
    F: Fn(MonitorDisableAutoEvent),
{
    callback(MonitorDisableAutoEvent::Started {
        width: config.width,
        height: config.height,
        poll_interval: config.poll_interval,
    });

    let mut watcher = ProcessWatcher::new();
    let mut active: Option<ActiveMonitorDisableRoute> = None;
    let mut game_running = false;
    let mut attempted_for_current_run = false;

    while !stop.load(Ordering::SeqCst) {
        let running = watcher.is_valorant_running();
        if running != game_running {
            game_running = running;
            callback(MonitorDisableAutoEvent::GameRunning(running));
        }

        if running {
            if active.is_none() && !attempted_for_current_run {
                attempted_for_current_run = true;
                match monitor_disable_route::apply_primary_custom_mode(config.width, config.height)
                {
                    Ok(route) => {
                        let from = (route.journal().target.width, route.journal().target.height);
                        active = Some(route);
                        callback(MonitorDisableAutoEvent::Applied {
                            from,
                            to: (config.width, config.height),
                        });
                    }
                    Err(error) => callback(MonitorDisableAutoEvent::Error(format!(
                        "检测到 {VALORANT_PROCESS} 后应用禁用 Monitor 路线失败: {error:#}"
                    ))),
                }
            }
        } else {
            attempted_for_current_run = false;
            if let Some(mut route) = active.take() {
                let resolution = (route.journal().target.width, route.journal().target.height);
                match route.restore() {
                    Ok(()) => callback(MonitorDisableAutoEvent::Restored { resolution }),
                    Err(error) => {
                        callback(MonitorDisableAutoEvent::Error(format!(
                            "检测到 {VALORANT_PROCESS} 退出后恢复禁用 Monitor 路线失败: {error:#}"
                        )));
                        active = Some(route);
                    }
                }
            }
        }

        sleep_responsive(config.poll_interval, &stop);
    }

    if let Some(mut route) = active {
        if let Err(error) = route.restore() {
            callback(MonitorDisableAutoEvent::Error(format!(
                "停止自动监控时恢复禁用 Monitor 路线失败: {error:#}"
            )));
        }
    }
    callback(MonitorDisableAutoEvent::Stopped);
}

fn sleep_responsive(duration: Duration, stop: &AtomicBool) {
    const STEP: Duration = Duration::from_millis(50);
    let mut remaining = duration;
    while !remaining.is_zero() && !stop.load(Ordering::SeqCst) {
        let current = remaining.min(STEP);
        thread::sleep(current);
        remaining = remaining.saturating_sub(current);
    }
}
