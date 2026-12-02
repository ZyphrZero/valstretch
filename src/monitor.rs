//! 自动监控：后台线程检测 VALORANT 进程，并在应用后等待该进程退出。
//!
//! - 检测到游戏启动（未运行 -> 运行）：根据游戏进程路径判断区服，备份并改写对应 ini 为拉伸配置，
//!   保存当前桌面分辨率并切换到目标分辨率。
//! - 检测到游戏退出（运行 -> 未运行）：按事务保存的精确文件列表还原 ini，恢复桌面分辨率。
//! - 监控停止时若仍处于“已应用”状态，会自动做一次还原，避免残留。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Context as _;

use crate::config::{self, ResolutionConfig};
use crate::display;
use crate::i18n::{self, Language};
use crate::legacy_route_recovery;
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
    let mut watcher = match ProcessWatcher::new() {
        Ok(watcher) => watcher,
        Err(error) => {
            log::error!("初始化进程监视器失败: {error:#}");
            cb(MonitorEvent::Error(format!("{error:#}")));
            return;
        }
    };
    let mut applied: Option<AppliedState> = None;
    let mut failed_pid = FailedPidGuard::default();
    let mut game_running = false;

    match legacy_route_recovery::restore_pending_transaction() {
        Ok(Some(res)) => cb(MonitorEvent::Restored { res }),
        Ok(None) => {}
        Err(error) => {
            log::error!("启动时恢复旧自动拉伸状态失败: {error:#}");
            cb(MonitorEvent::Error(format_restore_failed(
                monitor_language(&cfg),
                &error,
            )));
            return;
        }
    }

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

        let mut processes = watcher.valorant_processes();
        set_game_running(&cb, &mut game_running, !processes.is_empty());

        for process in &mut processes {
            watcher.wait_for_region_evidence(process, Duration::from_millis(300));
        }

        let Some(process) = failed_pid.process_to_apply(&processes) else {
            sleep_responsive(cfg.poll_interval, &stop);
            continue;
        };
        match select_config_root(&cfg, &process).and_then(|selected| {
            let exit_watch = ProcessExitWatch::open(process.pid)?;
            apply_all(&selected, cfg.width, cfg.height)
                .map(|components| (selected, components, exit_watch))
        }) {
            Ok((selected, components, exit_watch)) => {
                let files = components.files.len();
                let from = components.from_res;
                let to = components.to_res;
                let applied_state = AppliedState {
                    files: components.files,
                    saved_res: from,
                    transaction_id: components.transaction_id,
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
            Err(e) => {
                if failed_pid.record_failure(process.pid) {
                    log::error!("VALORANT PID {} 自动应用拉伸配置失败: {e:#}", process.pid);
                    cb(MonitorEvent::Error(format_apply_failed(
                        monitor_language(&cfg),
                        &e,
                    )));
                }
            }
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
    files: Vec<PathBuf>,
    saved_res: Res,
    transaction_id: String,
    exit_watch: ProcessExitWatch,
}

#[derive(Debug, Default)]
struct FailedPidGuard {
    pids: HashSet<u32>,
}

impl FailedPidGuard {
    fn process_to_apply(&mut self, processes: &[ValorantProcess]) -> Option<ValorantProcess> {
        self.pids
            .retain(|pid| processes.iter().any(|process| process.pid == *pid));
        process::select_process_for_monitor(processes, &self.pids, process::foreground_process_id())
    }

    fn record_failure(&mut self, pid: u32) -> bool {
        self.pids.insert(pid)
    }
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
    let mut ops = SystemLegacyRouteOps;
    match restore_legacy_transaction(
        &mut ops,
        &applied_state.files,
        applied_state.saved_res,
        &applied_state.transaction_id,
    ) {
        Ok(res) => cb(MonitorEvent::Restored { res }),
        Err(e) => {
            log::error!("自动拉伸恢复失败（{context:?}）: {e:#}");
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
    files: Vec<PathBuf>,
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
            .filter(|root| !root.as_os_str().is_empty())
            .cloned(),
        GameRegion::Intl => {
            (!cfg.config_root_intl.as_os_str().is_empty()).then(|| cfg.config_root_intl.clone())
        }
    }
    .ok_or_else(|| anyhow::anyhow!("{}", format_missing_config_root(lang, region)))?;
    let files = config::find_ini_files(&root, region);
    if files.is_empty() {
        return Err(anyhow::anyhow!(
            "{}",
            format_missing_config_root(lang, region)
        ));
    }

    Ok(SelectedConfigRoot {
        region,
        root,
        files,
    })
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
    let detail = config::format_config_error_for_user(err)
        .map(|message| format!("{message}\n当前状态：{}", err))
        .unwrap_or_else(|| format!("{err:#}"));
    i18n::tr(lang, "monitor.apply_failed", &[detail])
}

fn format_restore_failed(lang: Language, err: &anyhow::Error) -> String {
    let detail = config::format_config_error_for_user(err).unwrap_or_else(|| format!("{err:#}"));
    i18n::tr(lang, "monitor.restore_failed", &[detail])
}

fn format_exit_watch_failed(lang: Language, err: &anyhow::Error) -> String {
    i18n::tr(lang, "monitor.exit_watch_failed", &[err.to_string()])
}

fn format_cleanup_failed(lang: Language, err: &anyhow::Error) -> String {
    let detail = config::format_config_error_for_user(err).unwrap_or_else(|| format!("{err:#}"));
    i18n::tr(lang, "monitor.cleanup_failed", &[detail])
}

fn region_name(lang: Language, region: GameRegion) -> String {
    match region {
        GameRegion::Cn => i18n::t(lang, "region.cn"),
        GameRegion::Intl => i18n::t(lang, "region.intl"),
    }
}

trait LegacyRouteOps {
    fn current_resolution(&mut self) -> anyhow::Result<Res>;
    fn apply_ini(&mut self, path: &Path, config: &ResolutionConfig) -> anyhow::Result<()>;
    fn restore_ini(&mut self, path: &Path) -> anyhow::Result<()>;
    fn set_resolution(&mut self, width: u32, height: u32) -> anyhow::Result<()>;
    fn begin_recovery(&mut self, files: &[PathBuf], from_res: Res) -> anyhow::Result<String>;
    fn mark_ini_attempted(&mut self, transaction_id: &str, file: &Path) -> anyhow::Result<()>;
    fn mark_recovery_active(&mut self, transaction_id: &str) -> anyhow::Result<()>;
    fn finish_recovery(&mut self, transaction_id: &str) -> anyhow::Result<()>;
}

struct SystemLegacyRouteOps;

impl LegacyRouteOps for SystemLegacyRouteOps {
    fn current_resolution(&mut self) -> anyhow::Result<Res> {
        display::get_current_resolution().context("读取主显示器当前桌面分辨率失败")
    }

    fn apply_ini(&mut self, path: &Path, config: &ResolutionConfig) -> anyhow::Result<()> {
        config::apply_with_backup(path, config)
            .with_context(|| format!("备份或改写 ini {} 失败", path.display()))
    }

    fn restore_ini(&mut self, path: &Path) -> anyhow::Result<()> {
        config::restore_backup(path)
            .map(|_| ())
            .with_context(|| format!("从 .valbak 恢复 ini {} 失败", path.display()))
    }

    fn set_resolution(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        display::set_resolution(width, height)
            .with_context(|| format!("设置主显示器桌面分辨率为 {width}x{height} 失败"))
    }

    fn begin_recovery(&mut self, files: &[PathBuf], from_res: Res) -> anyhow::Result<String> {
        legacy_route_recovery::begin_transaction(files, from_res)
            .context("持久化旧 cfg/ini 路线恢复快照并启动看门狗失败")
    }

    fn mark_recovery_active(&mut self, transaction_id: &str) -> anyhow::Result<()> {
        legacy_route_recovery::mark_transaction_active(transaction_id)
            .context("持久化旧 cfg/ini 路线 active 阶段失败")
    }

    fn mark_ini_attempted(&mut self, transaction_id: &str, file: &Path) -> anyhow::Result<()> {
        legacy_route_recovery::mark_ini_attempted(transaction_id, file)
            .with_context(|| format!("在改写前持久化已尝试 ini {} 失败", file.display()))
    }

    fn finish_recovery(&mut self, transaction_id: &str) -> anyhow::Result<()> {
        legacy_route_recovery::finish_transaction(transaction_id)
            .context("删除已恢复的旧 cfg/ini 路线 journal 失败")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppliedLegacyComponents {
    files: Vec<PathBuf>,
    from_res: Res,
    to_res: Res,
    transaction_id: String,
}

/// 备份并应用拉伸配置 + 切换分辨率。
fn apply_all(
    selected: &SelectedConfigRoot,
    width: u32,
    height: u32,
) -> anyhow::Result<AppliedLegacyComponents> {
    let mut ops = SystemLegacyRouteOps;
    apply_legacy_components(&mut ops, selected.files.clone(), (width, height)).with_context(|| {
        format!(
            "处理 {} 的{}配置失败",
            selected.root.display(),
            selected.region.name()
        )
    })
}

fn apply_legacy_components<Ops: LegacyRouteOps>(
    ops: &mut Ops,
    mut files: Vec<PathBuf>,
    to_res: Res,
) -> anyhow::Result<AppliedLegacyComponents> {
    files.sort();
    files.dedup();
    anyhow::ensure!(
        !files.is_empty(),
        "未找到要修改的 GameUserSettings.ini；尚未读取或修改桌面显示状态"
    );

    let from_res = ops.current_resolution()?;
    anyhow::ensure!(
        from_res.0 > 0 && from_res.1 > 0,
        "主显示器返回无效的原始桌面分辨率 {}x{}；尚未修改任何 ini 或桌面显示状态",
        from_res.0,
        from_res.1
    );

    let resolution_config = ResolutionConfig::new(to_res.0, to_res.1);
    let mut attempted_files = Vec::with_capacity(files.len());
    let transaction_id = ops.begin_recovery(&files, from_res)?;
    let _diagnostic_scope = crate::diagnostics::transaction(&transaction_id);
    for file in &files {
        if let Err(error) = ops.mark_ini_attempted(&transaction_id, file) {
            let apply_error = anyhow::anyhow!(
                "准备应用 ini {} 时更新恢复 journal 失败: {error:#}",
                file.display()
            );
            return Err(compensate_apply_failure(
                ops,
                &attempted_files,
                from_res,
                &transaction_id,
                apply_error,
            ));
        }
        attempted_files.push(file.clone());
        if let Err(error) = ops.apply_ini(file, &resolution_config) {
            let apply_error = error.context(format!("应用 ini {} 失败", file.display()));
            return Err(compensate_apply_failure(
                ops,
                &attempted_files,
                from_res,
                &transaction_id,
                apply_error,
            ));
        }
    }

    if let Err(error) = ops.set_resolution(to_res.0, to_res.1) {
        let apply_error = anyhow::anyhow!(
            "切换主显示器到目标桌面分辨率 {}x{} 失败: {error:#}",
            to_res.0,
            to_res.1
        );
        return Err(compensate_apply_failure(
            ops,
            &attempted_files,
            from_res,
            &transaction_id,
            apply_error,
        ));
    }

    if let Err(error) = ops.mark_recovery_active(&transaction_id) {
        let apply_error =
            anyhow::anyhow!("目标 ini 与桌面分辨率已应用，但持久化 active 恢复阶段失败: {error:#}");
        return Err(compensate_apply_failure(
            ops,
            &attempted_files,
            from_res,
            &transaction_id,
            apply_error,
        ));
    }

    Ok(AppliedLegacyComponents {
        files,
        from_res,
        to_res,
        transaction_id,
    })
}

fn compensate_apply_failure<Ops: LegacyRouteOps>(
    ops: &mut Ops,
    files: &[PathBuf],
    from_res: Res,
    transaction_id: &str,
    apply_error: anyhow::Error,
) -> anyhow::Error {
    match restore_legacy_components(ops, files, from_res) {
        Ok(_) => match ops.finish_recovery(transaction_id) {
            Ok(()) => apply_error.context(format!(
                "已自动恢复所有已尝试的配置文件，并将桌面分辨率恢复到 {}x{}",
                from_res.0, from_res.1
            )),
            Err(finish_error) => apply_error.context(format!(
                "配置文件和桌面分辨率已恢复到 {}x{}，但清理恢复记录失败：{finish_error:#}。请完全退出 VALORANT 后重新启动 ValStretch 再次确认恢复；请勿删除恢复记录",
                from_res.0, from_res.1
            )),
        },
        Err(restore_error) => apply_error.context(format!(
            "自动恢复未完整完成：{restore_error:#}。请完全退出 VALORANT，按错误中列出的配置文件和桌面分辨率逐项处理，然后重新启动 ValStretch 重试；请勿删除 .valbak 或恢复记录"
        )),
    }
}

fn restore_legacy_transaction<Ops: LegacyRouteOps>(
    ops: &mut Ops,
    files: &[PathBuf],
    saved_res: Res,
    transaction_id: &str,
) -> anyhow::Result<Res> {
    let _diagnostic_scope = crate::diagnostics::transaction(transaction_id);
    crate::diagnostics::observe(
        "legacy_restore",
        serde_json::json!({"files":files,"saved_res":saved_res}),
        || {
            let restored = restore_legacy_components(ops, files, saved_res)?;
            ops.finish_recovery(transaction_id)?;
            Ok(restored)
        },
    )
}

fn restore_legacy_components<Ops: LegacyRouteOps>(
    ops: &mut Ops,
    files: &[PathBuf],
    saved_res: Res,
) -> anyhow::Result<Res> {
    legacy_route_recovery::restore_components_with(
        ops,
        files,
        saved_res,
        |ops, file| ops.restore_ini(file),
        |ops, resolution| ops.set_resolution(resolution.0, resolution.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum LegacyCall {
        CurrentResolution,
        BeginRecovery { files: Vec<PathBuf>, from_res: Res },
        MarkIniAttempted(PathBuf),
        Apply(PathBuf),
        Restore(PathBuf),
        SetResolution(Res),
        MarkRecoveryActive(String),
        FinishRecovery(String),
    }

    struct FakeLegacyRouteOps {
        calls: Vec<LegacyCall>,
        current_res: Res,
        current_error: Option<String>,
        apply_errors: HashMap<PathBuf, String>,
        restore_errors: HashMap<PathBuf, String>,
        resolution_errors: HashMap<Res, String>,
        begin_recovery_error: Option<String>,
        mark_recovery_error: Option<String>,
        mark_ini_error: Option<String>,
        finish_recovery_error: Option<String>,
        use_real_config_apply: bool,
    }

    impl FakeLegacyRouteOps {
        fn new(current_res: Res) -> Self {
            Self {
                calls: Vec::new(),
                current_res,
                current_error: None,
                apply_errors: HashMap::new(),
                restore_errors: HashMap::new(),
                resolution_errors: HashMap::new(),
                begin_recovery_error: None,
                mark_recovery_error: None,
                mark_ini_error: None,
                finish_recovery_error: None,
                use_real_config_apply: false,
            }
        }
    }

    impl LegacyRouteOps for FakeLegacyRouteOps {
        fn current_resolution(&mut self) -> anyhow::Result<Res> {
            self.calls.push(LegacyCall::CurrentResolution);
            if let Some(error) = &self.current_error {
                anyhow::bail!(error.clone());
            }
            Ok(self.current_res)
        }

        fn apply_ini(&mut self, path: &Path, config: &ResolutionConfig) -> anyhow::Result<()> {
            self.calls.push(LegacyCall::Apply(path.to_path_buf()));
            if self.use_real_config_apply {
                return config::apply_with_backup(path, config);
            }
            if let Some(error) = self.apply_errors.get(path) {
                anyhow::bail!(error.clone());
            }
            Ok(())
        }

        fn restore_ini(&mut self, path: &Path) -> anyhow::Result<()> {
            self.calls.push(LegacyCall::Restore(path.to_path_buf()));
            if let Some(error) = self.restore_errors.get(path) {
                anyhow::bail!(error.clone());
            }
            Ok(())
        }

        fn set_resolution(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
            let resolution = (width, height);
            self.calls.push(LegacyCall::SetResolution(resolution));
            if let Some(error) = self.resolution_errors.get(&resolution) {
                anyhow::bail!(error.clone());
            }
            Ok(())
        }

        fn begin_recovery(&mut self, files: &[PathBuf], from_res: Res) -> anyhow::Result<String> {
            self.calls.push(LegacyCall::BeginRecovery {
                files: files.to_vec(),
                from_res,
            });
            if let Some(error) = &self.begin_recovery_error {
                anyhow::bail!(error.clone());
            }
            Ok("test-transaction".to_string())
        }

        fn mark_recovery_active(&mut self, transaction_id: &str) -> anyhow::Result<()> {
            self.calls
                .push(LegacyCall::MarkRecoveryActive(transaction_id.to_string()));
            if let Some(error) = &self.mark_recovery_error {
                anyhow::bail!(error.clone());
            }
            Ok(())
        }

        fn mark_ini_attempted(&mut self, _transaction_id: &str, file: &Path) -> anyhow::Result<()> {
            self.calls
                .push(LegacyCall::MarkIniAttempted(file.to_path_buf()));
            if let Some(error) = &self.mark_ini_error {
                anyhow::bail!(error.clone());
            }
            Ok(())
        }

        fn finish_recovery(&mut self, transaction_id: &str) -> anyhow::Result<()> {
            self.calls
                .push(LegacyCall::FinishRecovery(transaction_id.to_string()));
            if let Some(error) = &self.finish_recovery_error {
                anyhow::bail!(error.clone());
            }
            Ok(())
        }
    }

    #[test]
    fn automatic_apply_preserves_structured_read_only_guidance_after_compensation() {
        let root = temp_dir("structured_read_only");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("GameUserSettings.ini");
        fs::write(&file, "[/Script/Engine.GameUserSettings]\n").unwrap();
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.use_real_config_apply = true;

        let error = apply_legacy_components(&mut ops, vec![file.clone()], (1440, 1080))
            .expect_err("read-only config must fail before display switching");
        let message = format_apply_failed(Language::ZhCn, &error);

        assert!(message.contains("需要处理：\n- 配置文件："));
        assert!(message.contains("原因：配置文件带有“只读”属性。"));
        assert!(message.contains("当前状态：已自动恢复"));
        assert!(!message.contains("备份或改写 ini"));
        assert!(message.contains(&file.display().to_string()));

        let mut permissions = fs::metadata(&file).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(permissions.mode() | 0o200);
        }
        #[cfg(not(unix))]
        {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
        }
        fs::set_permissions(&file, permissions).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn automatic_restore_formats_read_only_failure_without_the_raw_error_chain() {
        let root = temp_dir("structured_restore_read_only");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("GameUserSettings.ini");
        fs::write(&file, "current").unwrap();
        fs::write(config::backup_path(&file), "original").unwrap();
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();

        let error = config::restore_backup(&file).unwrap_err();
        let message = format_restore_failed(Language::ZhCn, &error);

        assert!(message.contains("游戏退出后未能完整恢复"));
        assert!(message.contains("需要处理：\n- 配置文件："));
        assert!(message.contains("原因：配置文件带有“只读”属性。"));
        assert!(!message.contains("旧 cfg/ini"));
        assert!(message.contains(&file.display().to_string()));

        let mut permissions = fs::metadata(&file).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(permissions.mode() | 0o200);
        }
        #[cfg(not(unix))]
        {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
        }
        fs::set_permissions(&file, permissions).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    fn ini(name: &str) -> PathBuf {
        PathBuf::from(name).join("GameUserSettings.ini")
    }

    fn fake_process(pid: u32) -> ValorantProcess {
        ValorantProcess {
            pid,
            exe: Some(PathBuf::from(format!("VALORANT-{pid}.exe"))),
            live_root: None,
            region: None,
            region_detection: process::RegionDetection::default(),
        }
    }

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
    fn legacy_apply_reads_resolution_then_applies_sorted_files_then_switches_resolution() {
        let first = ini("a");
        let second = ini("b");
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));

        let applied =
            apply_legacy_components(&mut ops, vec![second.clone(), first.clone()], (1440, 1080))
                .unwrap();

        assert_eq!(applied.files, [first.clone(), second.clone()]);
        assert_eq!(applied.from_res, (2560, 1440));
        assert_eq!(applied.to_res, (1440, 1080));
        assert_eq!(applied.transaction_id, "test-transaction");
        assert_eq!(
            ops.calls,
            [
                LegacyCall::CurrentResolution,
                LegacyCall::BeginRecovery {
                    files: vec![first.clone(), second.clone()],
                    from_res: (2560, 1440),
                },
                LegacyCall::MarkIniAttempted(first.clone()),
                LegacyCall::Apply(first),
                LegacyCall::MarkIniAttempted(second.clone()),
                LegacyCall::Apply(second),
                LegacyCall::SetResolution((1440, 1080)),
                LegacyCall::MarkRecoveryActive("test-transaction".to_string()),
            ]
        );
    }

    #[test]
    fn legacy_apply_with_no_files_does_not_read_or_change_display_state() {
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));

        let error = apply_legacy_components(&mut ops, Vec::new(), (1440, 1080)).unwrap_err();

        assert!(error.to_string().contains("未找到"));
        assert!(ops.calls.is_empty());
    }

    #[test]
    fn legacy_apply_resolution_read_failure_makes_no_system_changes() {
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.current_error = Some("injected resolution read failure".to_string());

        let error = apply_legacy_components(&mut ops, vec![ini("a")], (1440, 1080)).unwrap_err();

        assert!(error.to_string().contains("resolution read failure"));
        assert_eq!(ops.calls, [LegacyCall::CurrentResolution]);
    }

    #[test]
    fn legacy_apply_invalid_original_resolution_makes_no_system_changes() {
        let mut ops = FakeLegacyRouteOps::new((0, 1440));

        let error = apply_legacy_components(&mut ops, vec![ini("a")], (1440, 1080)).unwrap_err();

        assert!(error.to_string().contains("无效的原始桌面分辨率"));
        assert_eq!(ops.calls, [LegacyCall::CurrentResolution]);
    }

    #[test]
    fn legacy_recovery_journal_failure_happens_before_ini_or_display_changes() {
        let file = ini("a");
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.begin_recovery_error = Some("injected journal failure".to_string());

        let error =
            apply_legacy_components(&mut ops, vec![file.clone()], (1440, 1080)).unwrap_err();

        assert!(error.to_string().contains("journal failure"));
        assert_eq!(
            ops.calls,
            [
                LegacyCall::CurrentResolution,
                LegacyCall::BeginRecovery {
                    files: vec![file],
                    from_res: (2560, 1440),
                },
            ]
        );
    }

    #[test]
    fn active_journal_failure_compensates_every_component_and_finishes_recovery() {
        let files = [ini("a"), ini("b")];
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.mark_recovery_error = Some("injected active journal failure".to_string());

        let error = apply_legacy_components(&mut ops, files.to_vec(), (1440, 1080)).unwrap_err();

        assert!(format!("{error:#}").contains("active journal failure"));
        assert!(error.to_string().contains("已自动恢复"));
        assert_eq!(
            ops.calls,
            [
                LegacyCall::CurrentResolution,
                LegacyCall::BeginRecovery {
                    files: files.to_vec(),
                    from_res: (2560, 1440),
                },
                LegacyCall::MarkIniAttempted(files[0].clone()),
                LegacyCall::Apply(files[0].clone()),
                LegacyCall::MarkIniAttempted(files[1].clone()),
                LegacyCall::Apply(files[1].clone()),
                LegacyCall::SetResolution((1440, 1080)),
                LegacyCall::MarkRecoveryActive("test-transaction".to_string()),
                LegacyCall::Restore(files[0].clone()),
                LegacyCall::Restore(files[1].clone()),
                LegacyCall::SetResolution((2560, 1440)),
                LegacyCall::FinishRecovery("test-transaction".to_string()),
            ]
        );
    }

    #[test]
    fn first_and_middle_ini_failures_restore_every_attempted_file() {
        let files = [ini("a"), ini("b"), ini("c")];

        for failed_index in [0, 1] {
            let mut ops = FakeLegacyRouteOps::new((2560, 1440));
            ops.apply_errors.insert(
                files[failed_index].clone(),
                format!("injected apply failure {failed_index}"),
            );

            let error =
                apply_legacy_components(&mut ops, files.to_vec(), (1440, 1080)).unwrap_err();

            let mut expected = vec![
                LegacyCall::CurrentResolution,
                LegacyCall::BeginRecovery {
                    files: files.to_vec(),
                    from_res: (2560, 1440),
                },
            ];
            expected.extend(files[..=failed_index].iter().cloned().flat_map(|file| {
                [
                    LegacyCall::MarkIniAttempted(file.clone()),
                    LegacyCall::Apply(file),
                ]
            }));
            expected.extend(
                files[..=failed_index]
                    .iter()
                    .cloned()
                    .map(LegacyCall::Restore),
            );
            expected.push(LegacyCall::SetResolution((2560, 1440)));
            expected.push(LegacyCall::FinishRecovery("test-transaction".to_string()));
            assert_eq!(ops.calls, expected);
            assert!(error.to_string().contains("已自动恢复所有已尝试的配置文件"));
        }
    }

    #[test]
    fn target_resolution_failure_restores_all_files_and_original_resolution() {
        let files = [ini("a"), ini("b")];
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.resolution_errors.insert(
            (1440, 1080),
            "injected target resolution failure".to_string(),
        );

        let error = apply_legacy_components(&mut ops, files.to_vec(), (1440, 1080)).unwrap_err();

        assert_eq!(
            ops.calls,
            [
                LegacyCall::CurrentResolution,
                LegacyCall::BeginRecovery {
                    files: files.to_vec(),
                    from_res: (2560, 1440),
                },
                LegacyCall::MarkIniAttempted(files[0].clone()),
                LegacyCall::Apply(files[0].clone()),
                LegacyCall::MarkIniAttempted(files[1].clone()),
                LegacyCall::Apply(files[1].clone()),
                LegacyCall::SetResolution((1440, 1080)),
                LegacyCall::Restore(files[0].clone()),
                LegacyCall::Restore(files[1].clone()),
                LegacyCall::SetResolution((2560, 1440)),
                LegacyCall::FinishRecovery("test-transaction".to_string()),
            ]
        );
        assert!(format!("{error:#}").contains("target resolution failure"));
        assert!(error.to_string().contains("已自动恢复"));
    }

    #[test]
    fn restore_failure_does_not_stop_other_files_or_resolution_restore() {
        let files = [ini("a"), ini("b")];
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.restore_errors
            .insert(files[0].clone(), "injected restore failure".to_string());

        let error = restore_legacy_components(&mut ops, &files, (2560, 1440)).unwrap_err();

        assert_eq!(
            ops.calls,
            [
                LegacyCall::Restore(files[0].clone()),
                LegacyCall::Restore(files[1].clone()),
                LegacyCall::SetResolution((2560, 1440)),
            ]
        );
        assert!(format!("{error:#}").contains("injected restore failure"));
    }

    #[test]
    fn apply_and_all_compensation_errors_are_aggregated() {
        let files = [ini("a"), ini("b")];
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.resolution_errors
            .insert((1440, 1080), "injected target failure".to_string());
        ops.resolution_errors
            .insert((2560, 1440), "injected desktop restore failure".to_string());
        ops.restore_errors.insert(
            files[0].clone(),
            "injected first ini restore failure".to_string(),
        );
        ops.restore_errors.insert(
            files[1].clone(),
            "injected second ini restore failure".to_string(),
        );

        let error = apply_legacy_components(&mut ops, files.to_vec(), (1440, 1080)).unwrap_err();
        let message = format!("{error:#}");

        assert!(message.contains("injected target failure"));
        assert!(message.contains("injected first ini restore failure"));
        assert!(message.contains("injected second ini restore failure"));
        assert!(message.contains("injected desktop restore failure"));
        assert!(message.contains("自动恢复未完整完成"));
    }

    #[test]
    fn successful_transaction_restore_uses_its_exact_saved_file_list() {
        let saved_files = [ini("account-at-apply"), ini("sync-at-apply")];
        let unrelated_later_file = ini("account-created-later");
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));

        restore_legacy_transaction(&mut ops, &saved_files, (2560, 1440), "test-transaction")
            .unwrap();

        assert_eq!(
            ops.calls,
            [
                LegacyCall::Restore(saved_files[0].clone()),
                LegacyCall::Restore(saved_files[1].clone()),
                LegacyCall::SetResolution((2560, 1440)),
                LegacyCall::FinishRecovery("test-transaction".to_string()),
            ]
        );
        assert!(!ops
            .calls
            .contains(&LegacyCall::Restore(unrelated_later_file)));
    }

    #[test]
    fn failed_pid_does_not_block_other_pids_and_is_retried_after_exit() {
        let failed = fake_process(100);
        let new_process = fake_process(200);
        let mut guard = FailedPidGuard::default();

        assert_eq!(
            guard
                .process_to_apply(std::slice::from_ref(&failed))
                .unwrap()
                .pid,
            100
        );
        assert!(guard.record_failure(100));
        assert_eq!(
            guard
                .process_to_apply(&[failed.clone(), new_process.clone()])
                .unwrap()
                .pid,
            200
        );
        assert!(guard.record_failure(200));
        assert!(guard
            .process_to_apply(&[failed.clone(), new_process.clone()])
            .is_none());
        assert!(guard
            .process_to_apply(std::slice::from_ref(&new_process))
            .is_none());
        assert_eq!(
            guard
                .process_to_apply(std::slice::from_ref(&fake_process(300)))
                .unwrap()
                .pid,
            300
        );
    }

    #[test]
    fn failed_pid_only_causes_one_attempt_and_one_error_event() {
        let process = fake_process(100);
        let mut guard = FailedPidGuard::default();
        let mut attempts = 0;
        let mut errors = 0;

        for _ in 0..5 {
            if let Some(process) = guard.process_to_apply(std::slice::from_ref(&process)) {
                attempts += 1;
                if guard.record_failure(process.pid) {
                    errors += 1;
                }
            }
        }

        assert_eq!(attempts, 1);
        assert_eq!(errors, 1);
    }

    #[test]
    fn resolution_restore_is_attempted_when_config_restore_fails() {
        let file = ini("locked");
        let mut ops = FakeLegacyRouteOps::new((2560, 1440));
        ops.restore_errors
            .insert(file.clone(), "配置文件仍被占用".to_string());

        let result = restore_legacy_components(&mut ops, &[file], (2560, 1440));

        assert!(result.is_err());
        assert!(ops.calls.contains(&LegacyCall::SetResolution((2560, 1440))));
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
            exe: Some(
                live_root
                    .join("ShooterGame")
                    .join("Binaries")
                    .join("Win64")
                    .join(process::VALORANT_PROCESS),
            ),
            live_root: Some(live_root.clone()),
            region: Some(GameRegion::Cn),
            region_detection: process::RegionDetection::default(),
        };

        let selected = select_config_root(&cfg, &process).unwrap();

        assert_eq!(selected.region, GameRegion::Cn);
        assert_eq!(selected.root, live_root);
        assert_eq!(selected.files.len(), 1);
        assert!(selected.files[0].ends_with("GameUserSettings.ini"));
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
            exe: Some(
                riot_live
                    .join("ShooterGame")
                    .join("Binaries")
                    .join("Win64")
                    .join(process::VALORANT_PROCESS),
            ),
            live_root: Some(riot_live),
            region: Some(GameRegion::Intl),
            region_detection: process::RegionDetection::default(),
        };

        let selected = select_config_root(&cfg, &process).unwrap();

        assert_eq!(selected.region, GameRegion::Intl);
        assert_eq!(selected.root, local_data);
        assert_eq!(selected.files.len(), 1);
        assert!(selected.files[0].ends_with("GameUserSettings.ini"));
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
