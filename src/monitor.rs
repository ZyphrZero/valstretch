//! 自动监控：后台线程检测 VALORANT 进程，并在应用后等待该进程退出。
//!
//! - 检测到游戏启动（未运行 -> 运行）：根据游戏进程路径判断区服，备份并改写对应 ini 为拉伸配置，
//!   保存当前桌面分辨率并切换到目标分辨率。
//! - 检测到游戏退出（运行 -> 未运行）：从本次实际处理的配置根目录还原所有 ini，恢复桌面分辨率。
//! - 监控停止时若仍处于“已应用”状态，会自动做一次还原，避免残留。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::{self, ResolutionConfig};
use crate::display;
use crate::i18n::{self, Language};
use crate::process::{self, GameRegion, ProcessWatcher, ValorantProcess};
use crate::scaling::{self, ScalingReport};

/// 屏幕分辨率：(宽, 高)。
pub type Res = (u32, u32);

const PROCESS_EXIT_CHECK_INTERVAL: Duration = Duration::from_millis(100);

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
    /// UI language index; see `i18n::Language::from_index`.
    pub language: Arc<AtomicI32>,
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
    let mut game_running = false;

    cb(MonitorEvent::Log(format_monitor_started(
        monitor_language(&cfg),
        cfg.width,
        cfg.height,
        cfg.poll_interval,
        process::VALORANT_PROCESS,
    )));

    while !stop.load(Ordering::SeqCst) {
        if let Some(applied_state) = applied.as_ref() {
            match applied_state
                .exit_watch
                .has_exited(PROCESS_EXIT_CHECK_INTERVAL)
            {
                Ok(true) => {
                    if let Some(applied_state) = applied.take() {
                        set_game_running(&cb, &mut game_running, false);
                        restore_applied(&cfg, &cb, applied_state, RestoreContext::GameExited);
                    }
                }
                Ok(false) => {}
                Err(e) => {
                    cb(MonitorEvent::Error(format_exit_watch_failed(
                        monitor_language(&cfg),
                        &e,
                    )));
                    if let Some(applied_state) = applied.take() {
                        set_game_running(&cb, &mut game_running, false);
                        restore_applied(&cfg, &cb, applied_state, RestoreContext::GameExited);
                    }
                }
            }
            continue;
        }

        if let Some(process) = watcher.valorant_process() {
            set_game_running(&cb, &mut game_running, true);
            match select_config_root(&cfg, &process).and_then(|selected| {
                let exit_watch = ProcessExitWatch::open(process.pid)?;
                apply_all(&selected.root, selected.region, cfg.width, cfg.height)
                    .map(|(files, from, to)| (selected, files, from, to, exit_watch))
            }) {
                Ok((selected, files, from, to, exit_watch)) => {
                    let applied_state = AppliedState {
                        config_root: selected.root.clone(),
                        region: selected.region,
                        saved_res: from,
                        exit_watch,
                    };
                    cb(MonitorEvent::Applied {
                        files,
                        from_res: from,
                        to_res: to,
                        region: selected.region,
                    });
                    // 自动把 GPU 缩放设为全屏，消除两侧黑边（仅 NVIDIA）。
                    match scaling::apply_fullscreen_scaling() {
                        ScalingReport::Applied { targets, warning } => {
                            let lang = monitor_language(&cfg);
                            cb(MonitorEvent::Log(format_scaling_applied(lang, targets)));
                            if let Some(warning) = warning {
                                cb(MonitorEvent::Log(format_scaling_warning(lang, &warning)));
                            }
                        }
                        ScalingReport::NoTargets => {}
                        ScalingReport::Failed(e) => cb(MonitorEvent::Error(format_scaling_failed(
                            monitor_language(&cfg),
                            &e,
                        ))),
                    }

                    applied = Some(applied_state);
                }
                Err(e) => cb(MonitorEvent::Error(format_apply_failed(
                    monitor_language(&cfg),
                    &e,
                ))),
            }
        } else {
            set_game_running(&cb, &mut game_running, false);
        }

        sleep_responsive(cfg.poll_interval, &stop);
    }

    // 退出循环时（用户关闭自动模式或关闭程序）若仍处于已应用状态，做一次清理还原。
    if let Some(applied_state) = applied {
        set_game_running(&cb, &mut game_running, false);
        restore_applied(&cfg, &cb, applied_state, RestoreContext::Cleanup);
    }

    cb(MonitorEvent::Log(i18n::t(
        monitor_language(&cfg),
        "monitor.stopped",
    )));
}

#[derive(Debug)]
struct AppliedState {
    config_root: PathBuf,
    region: GameRegion,
    saved_res: Res,
    exit_watch: ProcessExitWatch,
}

#[derive(Debug, Clone, Copy)]
enum RestoreContext {
    GameExited,
    Cleanup,
}

fn restore_applied<F>(
    cfg: &MonitorConfig,
    cb: &F,
    applied_state: AppliedState,
    context: RestoreContext,
) where
    F: Fn(MonitorEvent),
{
    match restore_all(
        &applied_state.config_root,
        applied_state.region,
        Some(applied_state.saved_res),
    ) {
        Ok(res) => cb(MonitorEvent::Restored { res }),
        Err(e) => {
            let msg = match context {
                RestoreContext::GameExited => format_restore_failed(monitor_language(cfg), &e),
                RestoreContext::Cleanup => format_cleanup_failed(monitor_language(cfg), &e),
            };
            cb(MonitorEvent::Error(msg));
        }
    }
}

fn set_game_running<F>(cb: &F, current: &mut bool, running: bool)
where
    F: Fn(MonitorEvent),
{
    if *current != running {
        *current = running;
        cb(MonitorEvent::GameRunning(running));
    }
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
    let lang = monitor_language(cfg);
    let region = process
        .region
        .ok_or_else(|| anyhow::anyhow!("{}", format_unknown_region(lang)))?;

    let root = match region {
        GameRegion::Cn => process
            .live_root
            .as_ref()
            .and_then(|root| valid_config_root(root, region)),
        GameRegion::Intl => valid_config_root(&cfg.config_root_intl, region),
    };

    root.map(|root| SelectedConfigRoot { region, root })
        .ok_or_else(|| anyhow::anyhow!("{}", format_missing_config_root(lang, region)))
}

fn valid_config_root(root: &Path, region: GameRegion) -> Option<PathBuf> {
    (!root.as_os_str().is_empty() && !config::find_ini_files(root, region).is_empty())
        .then(|| root.to_path_buf())
}

fn monitor_language(cfg: &MonitorConfig) -> Language {
    Language::from_index(cfg.language.load(Ordering::SeqCst))
}

fn format_monitor_started(
    lang: Language,
    width: u32,
    height: u32,
    interval: Duration,
    process: &str,
) -> String {
    i18n::tr(
        lang,
        "monitor.started",
        &[
            width.to_string(),
            height.to_string(),
            interval.as_millis().to_string(),
            process.to_string(),
        ],
    )
}

fn format_scaling_applied(lang: Language, targets: usize) -> String {
    i18n::tr(lang, "monitor.scaling_applied", &[targets.to_string()])
}

fn format_scaling_failed(lang: Language, err: &anyhow::Error) -> String {
    i18n::tr(lang, "monitor.scaling_failed", &[err.to_string()])
}

fn format_scaling_warning(lang: Language, err: &anyhow::Error) -> String {
    i18n::tr(lang, "monitor.scaling_warning", &[err.to_string()])
}

fn format_unknown_region(lang: Language) -> String {
    i18n::t(lang, "monitor.unknown_region")
}

fn format_missing_config_root(lang: Language, region: GameRegion) -> String {
    i18n::tr(
        lang,
        "monitor.missing_config_root",
        &[region_name(lang, region)],
    )
}

fn format_apply_failed(lang: Language, err: &anyhow::Error) -> String {
    i18n::tr(lang, "monitor.apply_failed", &[err.to_string()])
}

fn format_restore_failed(lang: Language, err: &anyhow::Error) -> String {
    i18n::tr(lang, "monitor.restore_failed", &[err.to_string()])
}

fn format_exit_watch_failed(lang: Language, err: &anyhow::Error) -> String {
    i18n::tr(lang, "monitor.exit_watch_failed", &[err.to_string()])
}

fn format_cleanup_failed(lang: Language, err: &anyhow::Error) -> String {
    i18n::tr(lang, "monitor.cleanup_failed", &[err.to_string()])
}

fn region_name(lang: Language, region: GameRegion) -> String {
    match region {
        GameRegion::Cn => i18n::t(lang, "region.cn"),
        GameRegion::Intl => i18n::t(lang, "region.intl"),
    }
}

/// 备份并应用拉伸配置 + 切换分辨率。返回（处理的文件数，原分辨率，目标分辨率）。
fn apply_all(
    config_root: &Path,
    region: GameRegion,
    width: u32,
    height: u32,
) -> anyhow::Result<(usize, Res, Res)> {
    let files = config::find_ini_files(config_root, region);
    let res = ResolutionConfig::new(width, height);

    for f in &files {
        config::apply_with_backup(f, &res)?;
    }

    let from = display::get_current_resolution().unwrap_or((0, 0));
    display::set_resolution(width, height)?;

    Ok((files.len(), from, (width, height)))
}

/// 还原所有 ini 并恢复分辨率。
fn restore_all(
    config_root: &Path,
    region: GameRegion,
    saved_res: Option<Res>,
) -> anyhow::Result<Res> {
    let files = config::find_ini_files(config_root, region);
    restore_components(
        &files,
        saved_res,
        |file| config::restore_backup(file).map(|_| ()).map_err(Into::into),
        display::set_resolution,
    )
}

fn restore_components<RestoreFile, SetResolution>(
    files: &[PathBuf],
    saved_res: Option<Res>,
    mut restore_file: RestoreFile,
    mut set_resolution: SetResolution,
) -> anyhow::Result<Res>
where
    RestoreFile: FnMut(&Path) -> anyhow::Result<()>,
    SetResolution: FnMut(u32, u32) -> anyhow::Result<()>,
{
    let mut errors = Vec::new();

    for file in files {
        if let Err(e) = restore_file(file) {
            errors.push(format!("恢复 {} 失败: {e}", file.display()));
        }
    }

    if let Some((w, h)) = saved_res {
        if w > 0 && h > 0 {
            if let Err(e) = set_resolution(w, h) {
                errors.push(format!("恢复桌面分辨率到 {w}x{h} 失败: {e}"));
            }
        }
    }

    if errors.is_empty() {
        Ok(saved_res.unwrap_or((0, 0)))
    } else {
        anyhow::bail!(errors.join("; "))
    }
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

    fn write_ini(config_root: &Path, region: GameRegion) {
        match region {
            GameRegion::Cn => {
                // 国服：账户快照 + RiotLocalMachine 标记活跃账户。
                let ini_dir = config_root.join("uuid-test").join("WindowsClient");
                fs::create_dir_all(&ini_dir).unwrap();
                fs::write(ini_dir.join("GameUserSettings.ini"), "x").unwrap();
                let lm_dir = config_root.join("WindowsClient");
                fs::create_dir_all(&lm_dir).unwrap();
                fs::write(
                    lm_dir.join("RiotLocalMachine.ini"),
                    "[UserInfo]\nLastKnownUser=uuid-test",
                )
                .unwrap();
            }
            GameRegion::Intl => {
                // 国际服：UE4 标准顶层位置。
                let ini_dir = config_root.join("WindowsClient");
                fs::create_dir_all(&ini_dir).unwrap();
                fs::write(ini_dir.join("GameUserSettings.ini"), "x").unwrap();
            }
        }
    }

    fn monitor_cfg(cn: PathBuf, intl: PathBuf) -> MonitorConfig {
        MonitorConfig {
            config_root_cn: cn,
            config_root_intl: intl,
            width: 1440,
            height: 1080,
            poll_interval: Duration::from_millis(250),
            language: Arc::new(AtomicI32::new(0)),
        }
    }

    #[test]
    fn resolution_restore_is_attempted_when_config_restore_fails() {
        let files = vec![PathBuf::from("locked/GameUserSettings.ini")];
        let mut restored_resolution = None;

        let result = restore_components(
            &files,
            Some((2560, 1440)),
            |_| anyhow::bail!("配置文件仍被占用"),
            |width, height| {
                restored_resolution = Some((width, height));
                Ok(())
            },
        );

        assert!(result.is_err());
        assert_eq!(restored_resolution, Some((2560, 1440)));
    }

    #[test]
    fn cn_process_uses_live_root_from_process_path() {
        let base = temp_dir("cn_process");
        let live_root = base.join("Tencent Games").join("VALORANT").join("live");
        write_ini(
            &live_root.join("ShooterGame").join("Saved").join("Config"),
            GameRegion::Cn,
        );
        let stale_cn = base.join("stale-cn");
        let intl = base.join("intl");
        let cfg = monitor_cfg(stale_cn, intl);
        let process = ValorantProcess {
            pid: 1,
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
        write_ini(&local_data.join("Saved").join("Config"), GameRegion::Intl);
        let cfg = monitor_cfg(base.join("cn"), local_data.clone());
        let process = ValorantProcess {
            pid: 1,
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

#[cfg(windows)]
#[derive(Debug)]
struct ProcessExitWatch {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl ProcessExitWatch {
    fn open(pid: u32) -> anyhow::Result<Self> {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }?;

        Ok(Self { handle })
    }

    fn has_exited(&self, timeout: Duration) -> anyhow::Result<bool> {
        use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::WaitForSingleObject;

        let millis = timeout.as_millis().min(u32::MAX as u128) as u32;
        let result = unsafe { WaitForSingleObject(self.handle, millis) };

        if result == WAIT_OBJECT_0 {
            Ok(true)
        } else if result == WAIT_TIMEOUT {
            Ok(false)
        } else if result == WAIT_FAILED {
            Err(windows::core::Error::from_thread().into())
        } else {
            anyhow::bail!("unexpected WaitForSingleObject result: {:?}", result);
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessExitWatch {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;

        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
#[derive(Debug)]
struct ProcessExitWatch;

#[cfg(not(windows))]
impl ProcessExitWatch {
    fn open(pid: u32) -> anyhow::Result<Self> {
        anyhow::bail!("process exit watch requires Windows process handles (pid {pid})")
    }

    fn has_exited(&self, _timeout: Duration) -> anyhow::Result<bool> {
        unreachable!("non-Windows process exit watch cannot be opened")
    }
}

/// 分段睡眠，便于及时响应停止信号。
fn sleep_responsive(total: Duration, stop: &AtomicBool) {
    let step = Duration::from_millis(100);
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::SeqCst) {
        let sleep_for = step.min(total - waited);
        thread::sleep(sleep_for);
        waited += sleep_for;
    }
}
