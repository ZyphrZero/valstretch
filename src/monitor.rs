//! 自动监控：后台线程轮询 VALORANT 进程。
//!
//! - 检测到游戏启动（未运行 -> 运行）：根据游戏进程路径判断区服，备份并改写对应 ini 为拉伸配置，
//!   保存当前桌面分辨率并切换到目标分辨率。
//! - 检测到游戏退出（运行 -> 未运行）：从本次实际处理的配置根目录还原所有 ini，恢复桌面分辨率。
//! - 监控停止时若仍处于“已应用”状态，会自动做一次还原，避免残留。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::{self, ResolutionConfig};
use crate::display;
use crate::process::{self, GameRegion, ProcessWatcher, ValorantProcess};
use crate::scaling::{self, ScalingReport};

/// 屏幕分辨率：(宽, 高)。
pub type Res = (u32, u32);

/// 监控所需的配置快照（在开启自动模式时确定）。
#[derive(Debug, Clone)]
pub struct MonitorConfig {
    /// 国服游戏目录，通常是 `...\Tencent Games\VALORANT\live`。
    pub config_root_cn: PathBuf,
    /// 国际服本地配置数据目录，通常是 `%LOCALAPPDATA%\VALORANT`。
    pub config_root_intl: PathBuf,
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
        region: GameRegion,
        config_root: PathBuf,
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
    let mut applied: Option<AppliedState> = None;

    cb(MonitorEvent::Log(format!(
        "自动监控已启动，目标分辨率 {}x{}，每 {} 秒检测一次进程 {}",
        cfg.width,
        cfg.height,
        cfg.poll_interval.as_secs().max(1),
        process::VALORANT_PROCESS
    )));

    while !stop.load(Ordering::SeqCst) {
        let running_process = watcher.valorant_process();

        if let Some(process) = running_process.as_ref().filter(|_| applied.is_none()) {
            cb(MonitorEvent::GameRunning(true));
            match select_config_root(&cfg, process).and_then(|selected| {
                apply_all(&selected.root, cfg.width, cfg.height)
                    .map(|(files, from, to)| (selected, files, from, to))
            }) {
                Ok((selected, files, from, to)) => {
                    applied = Some(AppliedState {
                        config_root: selected.root.clone(),
                        saved_res: from,
                    });
                    cb(MonitorEvent::Applied {
                        files,
                        from_res: from,
                        to_res: to,
                        region: selected.region,
                        config_root: selected.root,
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
        } else if running_process.is_none() {
            if let Some(applied_state) = applied.take() {
                cb(MonitorEvent::GameRunning(false));
                match restore_all(&applied_state.config_root, Some(applied_state.saved_res)) {
                    Ok(res) => cb(MonitorEvent::Restored { res }),
                    Err(e) => cb(MonitorEvent::Error(format!("恢复原始配置失败: {e}"))),
                }
            }
        }

        sleep_responsive(cfg.poll_interval, &stop);
    }

    // 退出循环时（用户关闭自动模式或关闭程序）若仍处于已应用状态，做一次清理还原。
    if let Some(applied_state) = applied {
        match restore_all(&applied_state.config_root, Some(applied_state.saved_res)) {
            Ok(res) => cb(MonitorEvent::Restored { res }),
            Err(e) => cb(MonitorEvent::Error(format!("清理还原失败: {e}"))),
        }
    }

    cb(MonitorEvent::Log("自动监控已停止".to_string()));
}

#[derive(Debug, Clone)]
struct AppliedState {
    config_root: PathBuf,
    saved_res: Res,
}

#[derive(Debug, Clone)]
struct SelectedConfigRoot {
    region: GameRegion,
    root: PathBuf,
}

fn select_config_root(
    cfg: &MonitorConfig,
    process: &ValorantProcess,
) -> anyhow::Result<SelectedConfigRoot> {
    let region = process.region.ok_or_else(|| {
        anyhow::anyhow!(
            "无法从 VALORANT 进程路径判断区服: {}",
            process.exe.display()
        )
    })?;

    let root = match region {
        GameRegion::Cn => process
            .live_root
            .as_ref()
            .and_then(|root| valid_config_root(root)),
        GameRegion::Intl => valid_config_root(&cfg.config_root_intl),
    };

    root.map(|root| SelectedConfigRoot { region, root })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{}路径未配置或未找到 GameUserSettings.ini（游戏进程: {}）",
                region.name(),
                process.exe.display()
            )
        })
}

fn valid_config_root(root: &Path) -> Option<PathBuf> {
    (!root.as_os_str().is_empty() && !config::find_ini_files(root).is_empty())
        .then(|| root.to_path_buf())
}

/// 备份并应用拉伸配置 + 切换分辨率。返回（处理的文件数，原分辨率，目标分辨率）。
fn apply_all(config_root: &Path, width: u32, height: u32) -> anyhow::Result<(usize, Res, Res)> {
    let files = config::find_ini_files(config_root);
    let res = ResolutionConfig::new(width, height);

    for f in &files {
        config::apply_with_backup(f, &res)?;
    }

    let from = display::get_current_resolution().unwrap_or((0, 0));
    display::set_resolution(width, height)?;

    Ok((files.len(), from, (width, height)))
}

/// 还原所有 ini 并恢复分辨率。
fn restore_all(config_root: &Path, saved_res: Option<Res>) -> anyhow::Result<Res> {
    let files = config::find_ini_files(config_root);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("vsg_monitor_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn write_ini(config_root: &Path) {
        let ini_dir = config_root.join("uuid-test").join("WindowsClient");
        fs::create_dir_all(&ini_dir).unwrap();
        fs::write(ini_dir.join("GameUserSettings.ini"), "x").unwrap();
    }

    fn monitor_cfg(cn: PathBuf, intl: PathBuf) -> MonitorConfig {
        MonitorConfig {
            config_root_cn: cn,
            config_root_intl: intl,
            width: 1440,
            height: 1080,
            poll_interval: Duration::from_secs(2),
        }
    }

    #[test]
    fn cn_process_uses_live_root_from_process_path() {
        let base = temp_dir("cn_process");
        let live_root = base.join("Tencent Games").join("VALORANT").join("live");
        write_ini(&live_root.join("ShooterGame").join("Saved").join("Config"));
        let stale_cn = base.join("stale-cn");
        let intl = base.join("intl");
        let cfg = monitor_cfg(stale_cn, intl);
        let process = ValorantProcess {
            exe: live_root
                .join("ShooterGame")
                .join("Binaries")
                .join("Win64")
                .join(process::VALORANT_PROCESS),
            live_root: Some(live_root.clone()),
            region: Some(GameRegion::Cn),
        };

        let selected = select_config_root(&cfg, &process).unwrap();

        assert_eq!(selected.region, GameRegion::Cn);
        assert_eq!(selected.root, live_root);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn intl_process_uses_local_config_root_not_riot_live_root() {
        let base = temp_dir("intl_process");
        let riot_live = base.join("Riot Games").join("VALORANT").join("live");
        let local_data = base.join("LocalAppData").join("VALORANT");
        write_ini(&local_data.join("Saved").join("Config"));
        let cfg = monitor_cfg(base.join("cn"), local_data.clone());
        let process = ValorantProcess {
            exe: riot_live
                .join("ShooterGame")
                .join("Binaries")
                .join("Win64")
                .join(process::VALORANT_PROCESS),
            live_root: Some(riot_live),
            region: Some(GameRegion::Intl),
        };

        let selected = select_config_root(&cfg, &process).unwrap();

        assert_eq!(selected.region, GameRegion::Intl);
        assert_eq!(selected.root, local_data);
        let _ = fs::remove_dir_all(&base);
    }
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
