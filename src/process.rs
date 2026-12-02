//! VALORANT 游戏进程检测。

use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// VALORANT 游戏主进程名。
pub const VALORANT_PROCESS: &str = "VALORANT-Win64-Shipping.exe";

const LIVE_DIR: &str = "live";
const OFFICIAL_GAME_DIR: &str = "VALORANT";
const CN_PUBLISHER_DIR: &str = "Tencent Games";
const INTL_PUBLISHER_DIR: &str = "Riot Games";
const WEGAME_APPS_DIR: &str = "WeGameApps";
const WEGAME_RAIL_APPS_DIR: &str = "rail_apps";
const WEGAME_CN_GAME_DIRS: [&str; 2] = ["无畏契约(2001715)", "VALORANT(2001715)"];
const MAX_PARENT_PROCESS_DEPTH: usize = 8;
const REGION_EVIDENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(windows)]
const SECONDARY_EVIDENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameRegion {
    Cn,
    Intl,
}

impl GameRegion {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cn => "国服",
            Self::Intl => "国际服",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValorantProcess {
    pub pid: u32,
    /// 进程可执行文件路径。某些环境会拒绝或隐藏该路径；区服识别会继续
    /// 尝试父进程、签名和网络连接证据，但不会把进程名本身当作区服证据。
    pub exe: Option<PathBuf>,
    pub live_root: Option<PathBuf>,
    pub region: Option<GameRegion>,
    pub region_detection: RegionDetection,
}

#[derive(Debug, Clone)]
struct ParentProcess {
    name: String,
    exe: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct CachedRegionDetection {
    exe: Option<PathBuf>,
    detection: RegionDetection,
    checked_at: Instant,
}

struct SecondaryEvidenceState {
    evidence: Vec<RegionEvidence>,
    checked_at: Instant,
    pending: Option<Receiver<Vec<RegionEvidence>>>,
}

/// 进程监视器，内部复用一个 `System` 实例以减少开销。
pub struct ProcessWatcher {
    sys: System,
    region_cache: HashMap<u32, CachedRegionDetection>,
    secondary_evidence: HashMap<u32, SecondaryEvidenceState>,
}

impl ProcessWatcher {
    /// 创建进程监视器。sysinfo 初始化系统信息失败时返回带重试引导的错误。
    pub fn new() -> anyhow::Result<Self> {
        let sys = System::new().map_err(|error| {
            anyhow::anyhow!(
                "无法初始化 Windows 进程枚举（{error}），自动模式无法检测 VALORANT；请确认安全软件没有拦截 ValStretch 查询进程列表，然后重新开启自动拉伸"
            )
        })?;
        Ok(Self {
            sys,
            region_cache: HashMap::new(),
            secondary_evidence: HashMap::new(),
        })
    }

    /// 刷新进程列表并判断指定名称的进程是否正在运行（不区分大小写，`.exe` 可省略）。
    ///
    /// 仅刷新进程名（`ProcessRefreshKind::nothing()`），不抓取命令行 / 环境变量 / CPU 等，
    /// 大幅降低内存占用与单次扫描耗时（也让自动模式开关更跟手）。
    pub fn is_running(&mut self, name: &str) -> bool {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );

        self.sys.processes().values().any(|p| {
            let pname = p.name().to_string_lossy();
            process_name_matches(&pname, name)
        })
    }

    /// 便捷方法：检测 VALORANT 是否在运行。
    pub fn is_valorant_running(&mut self) -> bool {
        self.is_running(VALORANT_PROCESS)
    }

    /// 返回正在运行的 VALORANT 进程 PID / 路径，并综合多种独立证据判断区服。
    pub fn valorant_process(&mut self) -> Option<ValorantProcess> {
        let processes = self.valorant_processes();
        select_process_for_monitor(&processes, &HashSet::new(), foreground_process_id())
    }

    /// 返回全部正在运行的 VALORANT 进程，按 PID 稳定排序。
    ///
    /// 进程名只用于筛选 VALORANT PID，不能单独决定区服。
    pub fn valorant_processes(&mut self) -> Vec<ValorantProcess> {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );

        let pids: Vec<_> = self
            .sys
            .processes()
            .values()
            .filter_map(|p| {
                let pname = p.name().to_string_lossy();
                process_name_matches(&pname, VALORANT_PROCESS).then_some(p.pid())
            })
            .collect();
        if pids.is_empty() {
            return Vec::new();
        }

        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );

        let parent_chains = self.parent_process_chains(&pids);

        self.region_cache
            .retain(|pid, _| pids.iter().any(|candidate| candidate.as_u32() == *pid));
        self.secondary_evidence
            .retain(|pid, _| pids.iter().any(|candidate| candidate.as_u32() == *pid));

        let mut processes = Vec::with_capacity(pids.len());
        for pid in pids {
            let Some(process) = self.sys.process(pid) else {
                continue;
            };
            let exe = process.exe().map(Path::to_path_buf);
            let live_root = exe.as_deref().and_then(live_root_from_process_path);
            let parent_chain = parent_chains
                .get(&pid.as_u32())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let detection = self.detect_region(
                pid.as_u32(),
                exe.as_deref(),
                live_root.as_deref(),
                parent_chain,
            );
            processes.push(ValorantProcess {
                pid: pid.as_u32(),
                exe,
                live_root,
                region: detection.region,
                region_detection: detection,
            });
        }
        processes.sort_by_key(|process| process.pid);
        processes
    }

    fn parent_process_chains(&mut self, pids: &[Pid]) -> HashMap<u32, Vec<ParentProcess>> {
        let mut frontier = pids
            .iter()
            .filter_map(|pid| {
                self.sys
                    .process(*pid)
                    .and_then(|process| process.parent())
                    .map(|parent| (pid.as_u32(), parent))
            })
            .collect::<Vec<_>>();
        let mut visited = pids
            .iter()
            .map(|pid| (pid.as_u32(), HashSet::from([*pid])))
            .collect::<HashMap<_, _>>();
        let mut chains = HashMap::<u32, Vec<ParentProcess>>::new();

        for _ in 0..MAX_PARENT_PROCESS_DEPTH {
            let mut current = frontier
                .into_iter()
                .filter(|(owner, pid)| visited.entry(*owner).or_default().insert(*pid))
                .collect::<Vec<_>>();
            if current.is_empty() {
                break;
            }

            let mut refresh_pids = current.iter().map(|(_, pid)| *pid).collect::<Vec<_>>();
            refresh_pids.sort_unstable_by_key(|pid| pid.as_u32());
            refresh_pids.dedup();
            self.sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&refresh_pids),
                true,
                ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
            );

            let mut next = Vec::new();
            for (owner, pid) in current.drain(..) {
                let Some(process) = self.sys.process(pid) else {
                    continue;
                };
                chains.entry(owner).or_default().push(ParentProcess {
                    name: process.name().to_string_lossy().into_owned(),
                    exe: process.exe().map(Path::to_path_buf),
                });
                if let Some(parent) = process.parent() {
                    next.push((owner, parent));
                }
            }
            frontier = next;
        }
        chains
    }

    fn detect_region(
        &mut self,
        pid: u32,
        exe: Option<&Path>,
        live_root: Option<&Path>,
        parent_chain: &[ParentProcess],
    ) -> RegionDetection {
        let now = Instant::now();
        if let Some(cached) = self.region_cache.get(&pid) {
            if cached.exe.as_deref() == exe
                && now.duration_since(cached.checked_at) < REGION_EVIDENCE_REFRESH_INTERVAL
            {
                return cached.detection.clone();
            }
        }

        self.refresh_secondary_evidence(pid, exe);
        let mut evidence = primary_region_evidence(exe, live_root, None, None);
        append_parent_chain_evidence(
            &mut evidence,
            parent_chain
                .iter()
                .map(|parent| (Some(parent.name.as_str()), parent.exe.as_deref())),
        );
        if let Some(secondary) = self.secondary_evidence.get(&pid) {
            evidence.extend(secondary.evidence.iter().cloned());
        }
        let mut detection = resolve_region_evidence(evidence);
        detection.secondary_pending = self
            .secondary_evidence
            .get(&pid)
            .is_some_and(|secondary| secondary.pending.is_some());
        self.region_cache.insert(
            pid,
            CachedRegionDetection {
                exe: exe.map(Path::to_path_buf),
                detection: detection.clone(),
                checked_at: now,
            },
        );
        detection
    }

    fn refresh_secondary_evidence(&mut self, pid: u32, exe: Option<&Path>) {
        #[cfg(windows)]
        {
            let now = Instant::now();
            let state =
                self.secondary_evidence
                    .entry(pid)
                    .or_insert_with(|| SecondaryEvidenceState {
                        evidence: Vec::new(),
                        checked_at: now - SECONDARY_EVIDENCE_REFRESH_INTERVAL,
                        pending: None,
                    });
            if let Some(receiver) = state.pending.as_ref() {
                match receiver.try_recv() {
                    Ok(evidence) => {
                        state.evidence.extend(evidence);
                        state.checked_at = now;
                    }
                    Err(TryRecvError::Disconnected) => {
                        state.pending = None;
                        state.checked_at = now;
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if state.pending.is_none()
                && now.duration_since(state.checked_at) >= SECONDARY_EVIDENCE_REFRESH_INTERVAL
            {
                let executable = exe.map(Path::to_path_buf);
                let (sender, receiver) = mpsc::channel();
                thread::spawn(move || {
                    let signature_evidence = executable
                        .as_deref()
                        .map(signature_region_evidence)
                        .unwrap_or_default();
                    let _ = sender.send(signature_evidence);
                    let _ = sender.send(network_region_evidence(pid));
                });
                state.pending = Some(receiver);
                state.checked_at = now;
            }
        }
        #[cfg(not(windows))]
        let _ = (pid, exe);
    }

    /// Give background signature and reverse-DNS checks a bounded window before cfg collaboration.
    /// Timeout leaves the display transaction free to proceed without cfg edits.
    pub fn wait_for_region_evidence(&mut self, process: &mut ValorantProcess, timeout: Duration) {
        if !process.region_detection.secondary_pending {
            return;
        }
        let Some(state) = self.secondary_evidence.get_mut(&process.pid) else {
            return;
        };
        if state.pending.is_none() {
            return;
        }
        let started = Instant::now();
        loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            let result = state
                .pending
                .as_ref()
                .expect("pending evidence receiver was checked")
                .recv_timeout(remaining);
            match result {
                Ok(evidence) => state.evidence.extend(evidence),
                Err(RecvTimeoutError::Disconnected) => {
                    state.pending = None;
                    break;
                }
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
        state.checked_at = Instant::now();
        let mut combined = process
            .region_detection
            .evidence
            .iter()
            .filter(|item| {
                matches!(
                    item.source,
                    RegionEvidenceSource::ProcessPath | RegionEvidenceSource::ParentProcess
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        combined.extend(state.evidence.iter().cloned());
        process.region_detection = resolve_region_evidence(combined);
        process.region = process.region_detection.region;
        process.region_detection.secondary_pending = state.pending.is_some();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ProcessWindowState {
    pub client_width: u32,
    pub client_height: u32,
}

/// One read-only sample; absence includes hidden or minimized game windows.
pub fn observe_process_window(pid: u32) -> Result<Option<ProcessWindowState>> {
    imp::largest_visible_process_window(pid)
}

/// 引导模式切换后的桌面合成同步结果。
///
/// `DWM_E_COMPOSITIONDISABLED` 会在禁用 Monitor 后的显示拓扑重建期间短暂出现；
/// 此时窗口和显示模式的精确验证仍可成立，因此它只作为诊断警告而不是失败门禁。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopCompositionSync {
    Completed,
    Unavailable { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowExpectation {
    Ready,
    Exact { width: u32, height: u32 },
}

struct StableWindowObservation {
    expectation: WindowExpectation,
    required_samples: usize,
    last_match: Option<ProcessWindowState>,
    consecutive_samples: usize,
}

impl StableWindowObservation {
    fn new(expectation: WindowExpectation, required_samples: usize) -> Result<Self> {
        if required_samples == 0 {
            bail!("窗口稳定采样次数不能为 0");
        }
        Ok(Self {
            expectation,
            required_samples,
            last_match: None,
            consecutive_samples: 0,
        })
    }

    fn observe(&mut self, state: Option<ProcessWindowState>) -> bool {
        let matching = state.filter(|state| match self.expectation {
            WindowExpectation::Ready => state.client_width >= 640 && state.client_height >= 480,
            WindowExpectation::Exact { width, height } => {
                state.client_width == width && state.client_height == height
            }
        });
        let Some(matching) = matching else {
            self.last_match = None;
            self.consecutive_samples = 0;
            return false;
        };

        if self.last_match == Some(matching) {
            self.consecutive_samples += 1;
        } else {
            self.last_match = Some(matching);
            self.consecutive_samples = 1;
        }
        self.consecutive_samples >= self.required_samples
    }
}

pub fn wait_for_process_window_ready(
    pid: u32,
    timeout: Duration,
    poll_interval: Duration,
    stable_samples: usize,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<ProcessWindowState> {
    wait_for_process_window(
        pid,
        WindowExpectation::Ready,
        timeout,
        poll_interval,
        stable_samples,
        should_abort,
    )
}

pub fn wait_for_process_window_mode(
    pid: u32,
    width: u32,
    height: u32,
    timeout: Duration,
    poll_interval: Duration,
    stable_samples: usize,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<ProcessWindowState> {
    if width == 0 || height == 0 {
        bail!("等待游戏窗口模式时宽高不能为 0");
    }
    wait_for_process_window(
        pid,
        WindowExpectation::Exact { width, height },
        timeout,
        poll_interval,
        stable_samples,
        should_abort,
    )
}

/// Return the process owning the foreground window when Windows provides one.
/// This is a display-transaction preference only and does not contribute region evidence.
pub fn foreground_process_id() -> Option<u32> {
    imp::foreground_process_id()
}

fn wait_for_process_window(
    pid: u32,
    expectation: WindowExpectation,
    timeout: Duration,
    poll_interval: Duration,
    stable_samples: usize,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<ProcessWindowState> {
    if pid == 0 {
        bail!("等待游戏窗口时 PID 不能为 0");
    }
    if timeout.is_zero() || poll_interval.is_zero() {
        bail!("等待游戏窗口的超时和轮询间隔必须大于 0");
    }

    let started = Instant::now();
    let mut stable = StableWindowObservation::new(expectation, stable_samples)?;
    let mut last_state = None;
    loop {
        if should_abort() {
            bail!("游戏已退出或自动模式正在关闭，取消等待游戏窗口");
        }
        let state = imp::largest_visible_process_window(pid)?;
        last_state = state.or(last_state);
        if stable.observe(state) {
            return state.context("游戏窗口稳定条件已满足但窗口状态为空");
        }
        if started.elapsed() >= timeout {
            let expected = match expectation {
                WindowExpectation::Ready => "可见且尺寸稳定的游戏窗口".to_string(),
                WindowExpectation::Exact { width, height } => {
                    format!("连续稳定的 {width}x{height} 游戏客户区")
                }
            };
            let actual = last_state
                .map(|state| format!("{}x{}", state.client_width, state.client_height))
                .unwrap_or_else(|| "未找到可见游戏窗口".to_string());
            bail!(
                "等待 VALORANT PID {pid} 的{expected}超时（{}ms），最后观测: {actual}",
                timeout.as_millis()
            );
        }
        thread::sleep(poll_interval);
    }
}

pub fn flush_desktop_composition() -> Result<DesktopCompositionSync> {
    imp::flush_desktop_composition()
}

fn process_name_matches(actual: &str, expected: &str) -> bool {
    let bare = expected.strip_suffix(".exe").unwrap_or(expected);
    actual.eq_ignore_ascii_case(expected) || actual.eq_ignore_ascii_case(bare)
}

fn primary_region_evidence(
    exe: Option<&Path>,
    live_root: Option<&Path>,
    parent_name: Option<&str>,
    parent_exe: Option<&Path>,
) -> Vec<RegionEvidence> {
    let mut evidence = Vec::new();

    if let Some(path) = exe {
        append_path_evidence(&mut evidence, path, live_root);
    }
    append_parent_evidence(&mut evidence, parent_name, parent_exe);
    evidence
}

fn append_path_evidence(evidence: &mut Vec<RegionEvidence>, path: &Path, live_root: Option<&Path>) {
    let normalized = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if let Some(live_root) = live_root {
        if let Some(region) = game_region_from_live_root(live_root) {
            evidence.push(RegionEvidence {
                region,
                source: RegionEvidenceSource::ProcessPath,
                confidence: RegionEvidenceConfidence::High,
                detail: format!(
                    "识别到受支持的 {} 游戏 live 目录: {}",
                    region.name(),
                    live_root.display()
                ),
            });
        }
    }

    let cn_markers = [
        ("tencent", "路径包含 Tencent"),
        ("wegame", "路径包含 WeGame"),
        ("无畏契约", "路径包含无畏契约"),
        ("wegameapps", "路径包含 WeGameApps"),
        ("rail_apps", "路径包含 rail_apps"),
    ];
    for (marker, detail) in cn_markers {
        if normalized.contains(marker) {
            evidence.push(RegionEvidence {
                region: GameRegion::Cn,
                source: RegionEvidenceSource::ProcessPath,
                confidence: RegionEvidenceConfidence::Medium,
                detail: detail.to_string(),
            });
        }
    }
    if normalized
        .split('/')
        .any(|component| component == "qq" || component.starts_with("qq"))
    {
        evidence.push(RegionEvidence {
            region: GameRegion::Cn,
            source: RegionEvidenceSource::ProcessPath,
            confidence: RegionEvidenceConfidence::Medium,
            detail: "路径包含 QQ 启动器标记".to_string(),
        });
    }

    for (marker, detail) in [
        ("riot games", "路径包含 Riot Games"),
        ("riot client", "路径包含 Riot Client"),
    ] {
        if normalized.contains(marker) {
            evidence.push(RegionEvidence {
                region: GameRegion::Intl,
                source: RegionEvidenceSource::ProcessPath,
                confidence: RegionEvidenceConfidence::Medium,
                detail: detail.to_string(),
            });
        }
    }
}

fn append_parent_evidence(
    evidence: &mut Vec<RegionEvidence>,
    parent_name: Option<&str>,
    parent_exe: Option<&Path>,
) {
    let mut combined = String::new();
    if let Some(name) = parent_name {
        combined.push_str(name);
        combined.push(' ');
    }
    if let Some(path) = parent_exe {
        combined.push_str(&path.to_string_lossy());
    }
    let normalized = combined.replace('\\', "/").to_ascii_lowercase();

    let process_name = parent_name
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let executable_name = parent_exe
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let launcher_names = [
        "wegame.exe",
        "wegameclient.exe",
        "wegame_launcher.exe",
        "tgp_daemon.exe",
        "qq.exe",
        "qqgame.exe",
    ];
    if launcher_names.contains(&process_name.as_str())
        || launcher_names.contains(&executable_name.as_str())
        || normalized.contains("/tencent/")
        || normalized.contains("/tencent games/")
        || normalized.contains("/wegame/")
        || normalized.contains("/wegameapps/")
        || normalized.contains("/qq/")
    {
        evidence.push(RegionEvidence {
            region: GameRegion::Cn,
            source: RegionEvidenceSource::ParentProcess,
            confidence: RegionEvidenceConfidence::High,
            detail: format!(
                "父进程疑似腾讯/WeGame 启动器: {}",
                parent_name.unwrap_or("未知进程")
            ),
        });
    }

    if normalized.contains("riotclientservices.exe")
        || normalized.contains("riot client")
        || normalized.contains("riot games")
    {
        evidence.push(RegionEvidence {
            region: GameRegion::Intl,
            source: RegionEvidenceSource::ParentProcess,
            confidence: RegionEvidenceConfidence::High,
            detail: format!(
                "父进程疑似 Riot Client: {}",
                parent_name.unwrap_or("未知进程")
            ),
        });
    }
}

fn append_parent_chain_evidence<'a>(
    evidence: &mut Vec<RegionEvidence>,
    ancestors: impl IntoIterator<Item = (Option<&'a str>, Option<&'a Path>)>,
) {
    for (name, exe) in ancestors {
        append_parent_evidence(evidence, name, exe);
    }
}

fn resolve_region_evidence(evidence: Vec<RegionEvidence>) -> RegionDetection {
    let mut source_scores = [[0u32; 4]; 2];
    for item in &evidence {
        let region_index = match item.region {
            GameRegion::Cn => 0,
            GameRegion::Intl => 1,
        };
        let source_index = match item.source {
            RegionEvidenceSource::ProcessPath => 0,
            RegionEvidenceSource::ParentProcess => 1,
            RegionEvidenceSource::Signature => 2,
            RegionEvidenceSource::Network => 3,
        };
        source_scores[region_index][source_index] =
            source_scores[region_index][source_index].max(evidence_weight(item));
    }
    let scores: [u32; 2] = [source_scores[0].iter().sum(), source_scores[1].iter().sum()];

    let conflict = scores[0] > 0
        && scores[1] > 0
        && (scores[0].abs_diff(scores[1]) <= 2
            || scores[0].min(scores[1]) * 2 >= scores[0].max(scores[1]));
    let region = if conflict {
        None
    } else if scores[0] > scores[1] {
        Some(GameRegion::Cn)
    } else if scores[1] > scores[0] {
        Some(GameRegion::Intl)
    } else {
        None
    };
    RegionDetection {
        region,
        evidence,
        conflict,
        secondary_pending: false,
        process_selection_ambiguous: false,
    }
}

fn evidence_weight(item: &RegionEvidence) -> u32 {
    match (item.source, item.confidence) {
        (RegionEvidenceSource::ProcessPath, RegionEvidenceConfidence::High) => 8,
        (RegionEvidenceSource::ProcessPath, RegionEvidenceConfidence::Medium) => 4,
        (RegionEvidenceSource::ParentProcess, RegionEvidenceConfidence::High) => 7,
        (RegionEvidenceSource::ParentProcess, RegionEvidenceConfidence::Medium) => 5,
        (RegionEvidenceSource::Signature, RegionEvidenceConfidence::High) => 7,
        (RegionEvidenceSource::Signature, RegionEvidenceConfidence::Medium) => 4,
        (RegionEvidenceSource::Network, RegionEvidenceConfidence::High) => 6,
        (RegionEvidenceSource::Network, RegionEvidenceConfidence::Medium) => 4,
    }
}

fn evidence_source_name(source: RegionEvidenceSource) -> &'static str {
    match source {
        RegionEvidenceSource::ProcessPath => "路径",
        RegionEvidenceSource::ParentProcess => "父进程",
        RegionEvidenceSource::Signature => "数字签名",
        RegionEvidenceSource::Network => "网络连接",
    }
}

fn evidence_confidence_name(confidence: RegionEvidenceConfidence) -> &'static str {
    match confidence {
        RegionEvidenceConfidence::Medium => "中可信度",
        RegionEvidenceConfidence::High => "高可信度",
    }
}

fn classify_network_hostname(hostname: &str) -> Option<GameRegion> {
    let hostname = hostname.to_ascii_lowercase();
    if [
        "tencent.com",
        "tencentgames.com",
        "qq.com",
        "wegame.com",
        "qcloud.com",
    ]
    .iter()
    .any(|domain| hostname == *domain || hostname.ends_with(&format!(".{domain}")))
    {
        Some(GameRegion::Cn)
    } else if ["riotgames.com", "riotcdn.net", "riotcdn.com"]
        .iter()
        .any(|domain| hostname == *domain || hostname.ends_with(&format!(".{domain}")))
    {
        Some(GameRegion::Intl)
    } else {
        None
    }
}

#[cfg(windows)]
fn signature_region_evidence(path: &Path) -> Vec<RegionEvidence> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Security::Cryptography::{
        CertCloseStore, CertFindCertificateInStore, CertFreeCertificateContext, CertGetNameStringW,
        CryptMsgClose, CryptMsgGetParam, CryptQueryObject, CERT_FIND_SUBJECT_CERT, CERT_INFO,
        CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED,
        CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_FLAG_ALL,
        CERT_QUERY_OBJECT_FILE, CMSG_SIGNER_INFO, CMSG_SIGNER_INFO_PARAM, HCERTSTORE,
        PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
    };
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
        WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE,
        WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    let path_wide = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path_wide.as_ptr()),
        ..Default::default()
    };
    let mut trust_data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    trust_data.Anonymous.pFile = &mut file_info;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut action,
            &mut trust_data as *mut WINTRUST_DATA as *mut c_void,
        )
    };
    trust_data.dwStateAction = WTD_STATEACTION_CLOSE;
    let _ = unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut action,
            &mut trust_data as *mut WINTRUST_DATA as *mut c_void,
        )
    };
    if status != 0 {
        return Vec::new();
    }

    let mut store = HCERTSTORE::default();
    let mut message = std::ptr::null_mut::<c_void>();
    let queried = unsafe {
        CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            path_wide.as_ptr() as *const c_void,
            windows::Win32::Security::Cryptography::CERT_QUERY_CONTENT_TYPE_FLAGS(
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED.0
                    | CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED.0,
            ),
            CERT_QUERY_FORMAT_FLAG_ALL,
            0,
            None,
            None,
            None,
            Some(&mut store),
            Some(&mut message),
            None,
        )
    };
    if queried.is_err() {
        return Vec::new();
    }

    let mut evidence = Vec::new();
    let mut signer_size = 0u32;
    if unsafe { CryptMsgGetParam(message, CMSG_SIGNER_INFO_PARAM, 0, None, &mut signer_size) }
        .is_ok()
        && signer_size >= size_of::<CMSG_SIGNER_INFO>() as u32
    {
        let mut signer_storage = vec![0usize; (signer_size as usize).div_ceil(size_of::<usize>())];
        if unsafe {
            CryptMsgGetParam(
                message,
                CMSG_SIGNER_INFO_PARAM,
                0,
                Some(signer_storage.as_mut_ptr() as *mut c_void),
                &mut signer_size,
            )
        }
        .is_ok()
        {
            let signer = unsafe { &*(signer_storage.as_ptr() as *const CMSG_SIGNER_INFO) };
            let mut signer_info = CERT_INFO {
                Issuer: signer.Issuer,
                SerialNumber: signer.SerialNumber,
                ..Default::default()
            };
            let certificate = unsafe {
                CertFindCertificateInStore(
                    store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    0,
                    CERT_FIND_SUBJECT_CERT,
                    Some(&mut signer_info as *mut CERT_INFO as *const c_void),
                    None,
                )
            };
            if !certificate.is_null() {
                let mut name = [0u16; 512];
                let name_len = unsafe {
                    CertGetNameStringW(
                        certificate,
                        CERT_NAME_SIMPLE_DISPLAY_TYPE,
                        0,
                        None,
                        Some(&mut name),
                    )
                } as usize;
                let subject =
                    String::from_utf16_lossy(&name[..name_len.saturating_sub(1).min(name.len())]);
                let subject_lower = subject.to_ascii_lowercase();
                if subject_lower.contains("tencent") || subject.contains("腾讯") {
                    evidence.push(RegionEvidence {
                        region: GameRegion::Cn,
                        source: RegionEvidenceSource::Signature,
                        confidence: RegionEvidenceConfidence::High,
                        detail: format!("Authenticode 签名主体: {subject}"),
                    });
                } else if subject_lower.contains("riot games") {
                    evidence.push(RegionEvidence {
                        region: GameRegion::Intl,
                        source: RegionEvidenceSource::Signature,
                        confidence: RegionEvidenceConfidence::Medium,
                        detail: format!("Authenticode 签名主体: {subject}"),
                    });
                }
                let _ = unsafe { CertFreeCertificateContext(Some(certificate)) };
            }
        }
    }

    let _ = unsafe { CertCloseStore(Some(store), 0) };
    if !message.is_null() {
        let _ = unsafe { CryptMsgClose(Some(message as *const c_void)) };
    }
    evidence
}

#[cfg(not(windows))]
fn signature_region_evidence(_path: &Path) -> Vec<RegionEvidence> {
    Vec::new()
}

#[cfg(windows)]
fn network_region_evidence(pid: u32) -> Vec<RegionEvidence> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPTABLE_OWNER_PID, MIB_TCP_STATE_ESTAB, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows::Win32::Networking::WinSock::{
        socklen_t, GetNameInfoW, AF_INET, IN_ADDR, IN_ADDR_0, NI_NAMEREQD, SOCKADDR_IN,
    };

    let mut size = 0u32;
    let first = unsafe {
        GetExtendedTcpTable(
            None,
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if first != ERROR_INSUFFICIENT_BUFFER.0 || size == 0 {
        return Vec::new();
    }

    let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    let result = unsafe {
        GetExtendedTcpTable(
            Some(buffer.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if result != 0 {
        return Vec::new();
    }

    let table = buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
    let count = unsafe { (*table).dwNumEntries as usize };
    let rows = unsafe { std::slice::from_raw_parts((*table).table.as_ptr(), count) };
    let mut evidence = Vec::new();
    for row in rows.iter().filter(|row| {
        row.dwOwningPid == pid
            && row.dwState == MIB_TCP_STATE_ESTAB.0 as u32
            && row.dwRemoteAddr != 0
    }) {
        let address = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: row.dwRemoteAddr,
                },
            },
            ..Default::default()
        };
        let mut host = [0u16; 256];
        let status = unsafe {
            GetNameInfoW(
                &address as *const SOCKADDR_IN as *const _,
                socklen_t(size_of::<SOCKADDR_IN>() as i32),
                Some(&mut host),
                None,
                NI_NAMEREQD as i32,
            )
        };
        if status != 0 {
            continue;
        }
        let host = String::from_utf16_lossy(
            &host[..host
                .iter()
                .position(|value| *value == 0)
                .unwrap_or(host.len())],
        );
        if let Some(region) = classify_network_hostname(&host) {
            if evidence
                .iter()
                .any(|item: &RegionEvidence| item.detail.ends_with(&host))
            {
                continue;
            }
            evidence.push(RegionEvidence {
                region,
                source: RegionEvidenceSource::Network,
                confidence: RegionEvidenceConfidence::Medium,
                detail: format!("活动 TCP 连接反向解析域名: {host}"),
            });
        }
    }
    evidence
}

#[cfg(not(windows))]
fn network_region_evidence(_pid: u32) -> Vec<RegionEvidence> {
    Vec::new()
}

fn live_root_from_process_path(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|p| game_region_from_live_root(p).is_some())
        .map(Path::to_path_buf)
}

fn game_region_from_live_root(path: &Path) -> Option<GameRegion> {
    let live = path.file_name()?.to_string_lossy();
    if !live.eq_ignore_ascii_case(LIVE_DIR) {
        return None;
    }

    let game_root = path.parent()?;
    let game_dir = game_root.file_name()?.to_string_lossy();
    if game_dir.eq_ignore_ascii_case(OFFICIAL_GAME_DIR) {
        let parent = game_root.parent()?;
        let parent_dir = parent.file_name()?.to_string_lossy();
        return if parent_dir.eq_ignore_ascii_case(CN_PUBLISHER_DIR)
            || parent_dir.eq_ignore_ascii_case(WEGAME_APPS_DIR)
        {
            Some(GameRegion::Cn)
        } else if parent_dir.eq_ignore_ascii_case(INTL_PUBLISHER_DIR) {
            Some(GameRegion::Intl)
        } else if parent_dir.eq_ignore_ascii_case(WEGAME_RAIL_APPS_DIR)
            && parent
                .parent()?
                .file_name()?
                .to_string_lossy()
                .eq_ignore_ascii_case(WEGAME_APPS_DIR)
        {
            Some(GameRegion::Cn)
        } else {
            None
        };
    }

    // 带应用 ID 的 WeGame 目录不依赖父级层次，覆盖客户端迁移产生的中间目录变化。
    WEGAME_CN_GAME_DIRS
        .iter()
        .any(|candidate| game_dir.eq_ignore_ascii_case(candidate))
        .then_some(GameRegion::Cn)
}

#[cfg(windows)]
mod imp {
    use super::{DesktopCompositionSync, ProcessWindowState};
    use anyhow::{Context, Result};
    use windows::core::BOOL;
    use windows::Win32::Foundation::{DWM_E_COMPOSITIONDISABLED, HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetForegroundWindow, GetWindow, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, GW_OWNER,
    };

    pub(super) fn foreground_process_id() -> Option<u32> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        (pid != 0).then_some(pid)
    }

    struct EnumContext {
        pid: u32,
        largest: Option<ProcessWindowState>,
    }

    pub(super) fn largest_visible_process_window(pid: u32) -> Result<Option<ProcessWindowState>> {
        let mut context = EnumContext { pid, largest: None };
        unsafe {
            EnumWindows(
                Some(enum_process_window),
                LPARAM((&mut context as *mut EnumContext) as isize),
            )
        }
        .context("EnumWindows 枚举 VALORANT 窗口失败")?;
        Ok(context.largest)
    }

    unsafe extern "system" fn enum_process_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let context = unsafe { &mut *(lparam.0 as *mut EnumContext) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != context.pid
            || !unsafe { IsWindowVisible(hwnd) }.as_bool()
            || unsafe { IsIconic(hwnd) }.as_bool()
        {
            return BOOL(1);
        }
        if unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|owner| !owner.0.is_null()) {
            return BOOL(1);
        }

        let mut rect = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() {
            return BOOL(1);
        }
        let Ok(client_width) = u32::try_from(rect.right.saturating_sub(rect.left)) else {
            return BOOL(1);
        };
        let Ok(client_height) = u32::try_from(rect.bottom.saturating_sub(rect.top)) else {
            return BOOL(1);
        };
        if client_width == 0 || client_height == 0 {
            return BOOL(1);
        }
        let candidate = ProcessWindowState {
            client_width,
            client_height,
        };
        let candidate_area = u64::from(client_width) * u64::from(client_height);
        let largest_area = context
            .largest
            .map(|window| u64::from(window.client_width) * u64::from(window.client_height))
            .unwrap_or(0);
        if candidate_area > largest_area {
            context.largest = Some(candidate);
        }
        BOOL(1)
    }

    pub(super) fn flush_desktop_composition() -> Result<DesktopCompositionSync> {
        match unsafe { DwmFlush() } {
            Ok(()) => Ok(DesktopCompositionSync::Completed),
            Err(error) if error.code() == DWM_E_COMPOSITIONDISABLED => {
                Ok(DesktopCompositionSync::Unavailable {
                    detail: error.to_string(),
                })
            }
            Err(error) => Err(error).context("DwmFlush 等待引导模式合成失败"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionEvidenceSource {
    ProcessPath,
    ParentProcess,
    Signature,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionEvidenceConfidence {
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionEvidence {
    pub region: GameRegion,
    pub source: RegionEvidenceSource,
    pub confidence: RegionEvidenceConfidence,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegionDetection {
    pub region: Option<GameRegion>,
    pub evidence: Vec<RegionEvidence>,
    pub conflict: bool,
    pub secondary_pending: bool,
    pub process_selection_ambiguous: bool,
}

impl RegionDetection {
    pub fn summary(&self) -> String {
        if self.evidence.is_empty() {
            return if self.process_selection_ambiguous {
                "多个 VALORANT PID 同时运行，但至少一个 PID 的区服未知，无法确认当前游戏区服"
                    .to_string()
            } else if self.secondary_pending {
                "路径和父进程没有确认区服，数字签名与活动连接证据仍在后台检查".to_string()
            } else {
                "没有获得路径、父进程、签名或网络连接证据".to_string()
            };
        }
        let evidence = self
            .evidence
            .iter()
            .map(|item| {
                format!(
                    "{}={}（{}）：{}",
                    evidence_source_name(item.source),
                    item.region.name(),
                    evidence_confidence_name(item.confidence),
                    item.detail
                )
            })
            .collect::<Vec<_>>()
            .join("；");
        let evidence = if self.conflict {
            format!("证据冲突：{evidence}")
        } else {
            evidence
        };
        let evidence = if self.process_selection_ambiguous {
            format!("多个 VALORANT PID 无法关联到唯一当前区服；{evidence}")
        } else {
            evidence
        };
        if self.secondary_pending {
            format!("{evidence}；签名与活动连接证据仍在后台检查")
        } else {
            evidence
        }
    }
}

/// Prefer the foreground game window; when its PID is unavailable, don't infer cfg ownership from
/// PID order if multiple VALORANT processes are running.
pub fn select_process_for_monitor(
    processes: &[ValorantProcess],
    excluded_pids: &HashSet<u32>,
    preferred_pid: Option<u32>,
) -> Option<ValorantProcess> {
    let available = processes
        .iter()
        .filter(|process| !excluded_pids.contains(&process.pid))
        .collect::<Vec<_>>();
    if available.is_empty() {
        return None;
    }
    if let Some(process) = preferred_pid.and_then(|pid| {
        processes
            .iter()
            .find(|process| process.pid == pid && !excluded_pids.contains(&pid))
    }) {
        return Some(process.clone());
    }
    if processes.len() == 1 {
        return available.into_iter().next().cloned();
    }

    let mut supported_regions = Vec::new();
    for process in processes {
        if let Some(region) = process.region {
            push_unique_region(&mut supported_regions, region);
        } else if process.region_detection.conflict {
            for evidence in &process.region_detection.evidence {
                push_unique_region(&mut supported_regions, evidence.region);
            }
        }
    }

    let mut selected = available
        .into_iter()
        .min_by_key(|process| process.pid)
        .cloned()?;
    let evidence = processes
        .iter()
        .flat_map(|process| {
            process.region_detection.evidence.iter().map(move |item| {
                let mut item = item.clone();
                item.detail = format!("PID {}：{}", process.pid, item.detail);
                item
            })
        })
        .collect();
    selected.region = None;
    selected.region_detection = RegionDetection {
        region: None,
        evidence,
        conflict: supported_regions.len() > 1,
        secondary_pending: processes
            .iter()
            .any(|process| process.region_detection.secondary_pending),
        process_selection_ambiguous: true,
    };
    Some(selected)
}

fn push_unique_region(regions: &mut Vec<GameRegion>, region: GameRegion) {
    if !regions.contains(&region) {
        regions.push(region);
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{DesktopCompositionSync, ProcessWindowState};
    use anyhow::{bail, Result};

    pub(super) fn largest_visible_process_window(_pid: u32) -> Result<Option<ProcessWindowState>> {
        bail!("VALORANT 游戏窗口探针仅支持 Windows")
    }

    pub(super) fn foreground_process_id() -> Option<u32> {
        None
    }

    pub(super) fn flush_desktop_composition() -> Result<DesktopCompositionSync> {
        bail!("桌面合成同步仅支持 Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;

    fn process_path(publisher: &str) -> PathBuf {
        PathBuf::from("D:")
            .join(publisher)
            .join("VALORANT")
            .join("live")
            .join("ShooterGame")
            .join("Binaries")
            .join("Win64")
            .join("VALORANT-Win64-Shipping.exe")
    }

    fn live_path(publisher: &str) -> PathBuf {
        PathBuf::from("D:")
            .join(publisher)
            .join("VALORANT")
            .join("live")
    }

    fn wegame_cn_process_path() -> PathBuf {
        PathBuf::from("D:")
            .join("Tencent Games")
            .join("1")
            .join("WeGameApps")
            .join("rail_apps")
            .join("无畏契约(2001715)")
            .join("live")
            .join("ShooterGame")
            .join("Binaries")
            .join("Win64")
            .join("VALORANT-Win64-Shipping.exe")
    }

    fn wegame_cn_live_path() -> PathBuf {
        PathBuf::from("D:")
            .join("Tencent Games")
            .join("1")
            .join("WeGameApps")
            .join("rail_apps")
            .join("无畏契约(2001715)")
            .join("live")
    }

    fn executable_under_live_root(live_root: &Path) -> PathBuf {
        live_root
            .join("ShooterGame")
            .join("Binaries")
            .join("Win64")
            .join(VALORANT_PROCESS)
    }

    fn identified_process(pid: u32, region: GameRegion) -> ValorantProcess {
        ValorantProcess {
            pid,
            exe: None,
            live_root: None,
            region: Some(region),
            region_detection: RegionDetection {
                region: Some(region),
                evidence: vec![RegionEvidence {
                    region,
                    source: RegionEvidenceSource::ProcessPath,
                    confidence: RegionEvidenceConfidence::High,
                    detail: format!("PID {pid} process path"),
                }],
                ..RegionDetection::default()
            },
        }
    }

    #[test]
    fn process_name_alone_does_not_determine_region() {
        let exe = Path::new(r"C:\Games\VALORANT-Win64-Shipping.exe");
        let evidence = primary_region_evidence(Some(exe), None, None, None);
        assert_eq!(resolve_region_evidence(evidence).region, None);
    }

    #[test]
    fn path_and_parent_evidence_identify_their_publisher() {
        let cn_path = process_path("Tencent Games");
        let cn_live = live_root_from_process_path(&cn_path);
        let cn = resolve_region_evidence(primary_region_evidence(
            Some(&cn_path),
            cn_live.as_deref(),
            None,
            None,
        ));
        assert_eq!(cn.region, Some(GameRegion::Cn));

        let intl_path = process_path("Riot Games");
        let intl_live = live_root_from_process_path(&intl_path);
        let intl = resolve_region_evidence(primary_region_evidence(
            Some(&intl_path),
            intl_live.as_deref(),
            None,
            None,
        ));
        assert_eq!(intl.region, Some(GameRegion::Intl));

        let parent = Vec::new();
        let mut parent_evidence = parent;
        append_parent_evidence(
            &mut parent_evidence,
            Some("WeGame.exe"),
            Some(Path::new(r"C:\Program Files\Tencent\WeGame.exe")),
        );
        assert_eq!(
            resolve_region_evidence(parent_evidence).region,
            Some(GameRegion::Cn)
        );
    }

    #[test]
    fn contradictory_evidence_remains_unknown() {
        let evidence = vec![
            RegionEvidence {
                region: GameRegion::Cn,
                source: RegionEvidenceSource::ProcessPath,
                confidence: RegionEvidenceConfidence::High,
                detail: "腾讯路径".to_string(),
            },
            RegionEvidence {
                region: GameRegion::Intl,
                source: RegionEvidenceSource::Signature,
                confidence: RegionEvidenceConfidence::Medium,
                detail: "Riot 签名".to_string(),
            },
        ];
        let detection = resolve_region_evidence(evidence);
        assert_eq!(detection.region, None);
        assert!(detection.conflict);
        assert!(detection.summary().contains("证据冲突"));
    }

    #[test]
    fn supplied_cn_and_intl_install_paths_are_independently_identified() {
        let cn_exe = Path::new(r"F:\ACLOS\Tencent Games\VALORANT\live\VALORANT.exe");
        let intl_exe = Path::new(r"F:\Riot Games\VALORANT\live\VALORANT.exe");

        let cn_live_root = live_root_from_process_path(cn_exe).unwrap();
        let intl_live_root = live_root_from_process_path(intl_exe).unwrap();
        let cn = resolve_region_evidence(primary_region_evidence(
            Some(cn_exe),
            Some(&cn_live_root),
            None,
            None,
        ));
        let intl = resolve_region_evidence(primary_region_evidence(
            Some(intl_exe),
            Some(&intl_live_root),
            None,
            None,
        ));

        assert_eq!(cn.region, Some(GameRegion::Cn));
        assert_eq!(
            cn_live_root,
            PathBuf::from(r"F:\ACLOS\Tencent Games\VALORANT\live")
        );
        assert_eq!(intl.region, Some(GameRegion::Intl));
        assert_eq!(
            intl_live_root,
            PathBuf::from(r"F:\Riot Games\VALORANT\live")
        );
    }

    #[test]
    fn launcher_evidence_is_found_beyond_the_direct_parent() {
        let ancestors = [
            (
                Some("CrashHandler.exe"),
                Some(Path::new(r"C:\Games\VALORANT\CrashHandler.exe")),
            ),
            (
                Some("RiotClientServices.exe"),
                Some(Path::new(
                    r"C:\Program Files\Riot Games\RiotClientServices.exe",
                )),
            ),
        ];
        let mut evidence = Vec::new();

        append_parent_chain_evidence(&mut evidence, ancestors);

        let detection = resolve_region_evidence(evidence);
        assert_eq!(detection.region, Some(GameRegion::Intl));
        assert!(detection.evidence.iter().any(|item| {
            item.source == RegionEvidenceSource::ParentProcess
                && item.detail.contains("RiotClientServices.exe")
        }));
    }

    #[test]
    fn opposite_parent_and_signature_evidence_make_a_clear_cn_path_unknown() {
        let exe = Path::new(
            r"F:\ACLOS\Tencent Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
        );
        let live_root = live_root_from_process_path(exe).unwrap();
        let mut evidence = primary_region_evidence(Some(exe), Some(&live_root), None, None);
        append_parent_chain_evidence(
            &mut evidence,
            [(
                Some("RiotClientServices.exe"),
                Some(Path::new(
                    r"C:\Program Files\Riot Games\RiotClientServices.exe",
                )),
            )],
        );
        evidence.push(RegionEvidence {
            region: GameRegion::Intl,
            source: RegionEvidenceSource::Signature,
            confidence: RegionEvidenceConfidence::High,
            detail: "Riot Games, Inc.".to_string(),
        });

        let detection = resolve_region_evidence(evidence);

        assert_eq!(detection.region, None);
        assert!(detection.conflict);
    }

    #[test]
    fn unknown_parallel_pid_prevents_cfg_selection_from_an_identified_pid() {
        let unknown = ValorantProcess {
            pid: 10,
            exe: None,
            live_root: None,
            region: None,
            region_detection: RegionDetection::default(),
        };
        let intl = identified_process(20, GameRegion::Intl);

        let selected = select_process_for_monitor(&[unknown, intl], &HashSet::new(), None).unwrap();

        assert_eq!(selected.pid, 10);
        assert_eq!(selected.region, None);
        assert!(selected.region_detection.process_selection_ambiguous);
        assert!(selected
            .region_detection
            .summary()
            .contains("多个 VALORANT PID"));
    }

    #[test]
    fn multiple_pids_without_a_foreground_identity_leave_cfg_region_unknown() {
        let processes = [
            identified_process(100, GameRegion::Cn),
            identified_process(200, GameRegion::Cn),
        ];

        let selected = select_process_for_monitor(&processes, &HashSet::new(), None).unwrap();

        assert_eq!(selected.pid, 100);
        assert_eq!(selected.region, None);
        assert!(selected.region_detection.process_selection_ambiguous);
    }

    #[test]
    fn opposite_region_pids_leave_cfg_selection_unknown() {
        let processes = [
            identified_process(100, GameRegion::Cn),
            identified_process(200, GameRegion::Intl),
        ];

        let selected = select_process_for_monitor(&processes, &HashSet::new(), None).unwrap();

        assert_eq!(selected.pid, 100);
        assert_eq!(selected.region, None);
        assert!(selected.region_detection.conflict);
        assert!(selected.region_detection.process_selection_ambiguous);
        assert!(selected.region_detection.summary().contains("PID 200"));

        let foreground_selected =
            select_process_for_monitor(&processes, &HashSet::new(), Some(200)).unwrap();
        assert_eq!(foreground_selected.pid, 200);
        assert_eq!(foreground_selected.region, Some(GameRegion::Intl));
        assert!(!foreground_selected.region_detection.conflict);
        assert!(
            !foreground_selected
                .region_detection
                .process_selection_ambiguous
        );
    }

    #[test]
    fn conflicting_foreground_pid_does_not_fall_back_to_another_regions_pid() {
        let foreground = ValorantProcess {
            pid: 200,
            exe: None,
            live_root: None,
            region: None,
            region_detection: RegionDetection {
                evidence: vec![
                    RegionEvidence {
                        region: GameRegion::Cn,
                        source: RegionEvidenceSource::ParentProcess,
                        confidence: RegionEvidenceConfidence::High,
                        detail: "WeGame 祖先进程".to_string(),
                    },
                    RegionEvidence {
                        region: GameRegion::Intl,
                        source: RegionEvidenceSource::ProcessPath,
                        confidence: RegionEvidenceConfidence::High,
                        detail: "Riot 游戏路径".to_string(),
                    },
                ],
                conflict: true,
                ..RegionDetection::default()
            },
        };
        let processes = [identified_process(100, GameRegion::Cn), foreground];

        let selected = select_process_for_monitor(&processes, &HashSet::new(), Some(200)).unwrap();

        assert_eq!(selected.pid, 200);
        assert_eq!(selected.region, None);
        assert!(selected.region_detection.conflict);
        assert!(!selected.region_detection.process_selection_ambiguous);
    }

    #[test]
    fn a_failed_pid_does_not_hide_another_running_game_pid() {
        let processes = [
            identified_process(100, GameRegion::Cn),
            identified_process(200, GameRegion::Cn),
        ];
        let failed = [100].into_iter().collect();

        let selected = select_process_for_monitor(&processes, &failed, Some(200)).unwrap();

        assert_eq!(selected.pid, 200);
        assert_eq!(selected.region, Some(GameRegion::Cn));
    }

    #[test]
    fn independent_sources_can_resolve_a_weaker_conflicting_signal() {
        let evidence = vec![
            RegionEvidence {
                region: GameRegion::Cn,
                source: RegionEvidenceSource::ProcessPath,
                confidence: RegionEvidenceConfidence::Medium,
                detail: "Tencent 路径标记".to_string(),
            },
            RegionEvidence {
                region: GameRegion::Cn,
                source: RegionEvidenceSource::ParentProcess,
                confidence: RegionEvidenceConfidence::High,
                detail: "WeGame 父进程".to_string(),
            },
            RegionEvidence {
                region: GameRegion::Intl,
                source: RegionEvidenceSource::Signature,
                confidence: RegionEvidenceConfidence::Medium,
                detail: "Riot 签名".to_string(),
            },
        ];

        let detection = resolve_region_evidence(evidence);

        assert_eq!(detection.region, Some(GameRegion::Cn));
        assert!(!detection.conflict);
    }

    #[test]
    fn repeated_path_markers_do_not_outvote_a_different_path_signal() {
        let mut evidence = Vec::new();
        append_path_evidence(
            &mut evidence,
            Path::new(r"D:\Tencent\WeGameApps\rail_apps\VALORANT.exe"),
            None,
        );
        append_path_evidence(
            &mut evidence,
            Path::new(r"D:\Riot Games\VALORANT.exe"),
            None,
        );
        let detection = resolve_region_evidence(evidence);
        assert_eq!(detection.region, None);
        assert!(detection.conflict);
    }

    #[test]
    fn network_domain_evidence_uses_dns_suffix_boundaries() {
        assert_eq!(
            classify_network_hostname("match.tencent.com"),
            Some(GameRegion::Cn)
        );
        assert_eq!(
            classify_network_hostname("edge.riotgames.com"),
            Some(GameRegion::Intl)
        );
        assert_eq!(classify_network_hostname("tencent.example.org"), None);
        assert_eq!(classify_network_hostname("riotgames.example.org"), None);
    }

    #[test]
    fn background_secondary_evidence_updates_the_pid_region() {
        let mut watcher = ProcessWatcher::new().unwrap();
        let (sender, receiver) = mpsc::channel();
        sender
            .send(vec![RegionEvidence {
                region: GameRegion::Intl,
                source: RegionEvidenceSource::Signature,
                confidence: RegionEvidenceConfidence::Medium,
                detail: "Riot Games, Inc.".to_string(),
            }])
            .unwrap();
        drop(sender);
        watcher.secondary_evidence.insert(
            42,
            SecondaryEvidenceState {
                evidence: Vec::new(),
                checked_at: Instant::now(),
                pending: Some(receiver),
            },
        );
        let mut process = ValorantProcess {
            pid: 42,
            exe: None,
            live_root: None,
            region: None,
            region_detection: RegionDetection {
                secondary_pending: true,
                ..RegionDetection::default()
            },
        };

        watcher.wait_for_region_evidence(&mut process, Duration::from_millis(20));

        assert_eq!(process.region, Some(GameRegion::Intl));
        assert_eq!(process.region_detection.evidence.len(), 1);
        assert!(!process.region_detection.secondary_pending);
    }

    #[test]
    fn detects_cn_region_from_process_path() {
        let path = process_path("Tencent Games");
        let live = live_root_from_process_path(&path).unwrap();

        assert_eq!(live, live_path("Tencent Games"));
        assert_eq!(game_region_from_live_root(&live), Some(GameRegion::Cn));
    }

    #[test]
    fn detects_intl_region_from_process_path() {
        let path = process_path("Riot Games");
        let live = live_root_from_process_path(&path).unwrap();

        assert_eq!(live, live_path("Riot Games"));
        assert_eq!(game_region_from_live_root(&live), Some(GameRegion::Intl));
    }

    #[test]
    fn detects_wegame_cn_region_from_process_path() {
        let live = live_root_from_process_path(&wegame_cn_process_path()).unwrap();

        assert_eq!(live, wegame_cn_live_path());
        assert_eq!(game_region_from_live_root(&live), Some(GameRegion::Cn));
    }

    #[test]
    fn detects_english_named_wegame_app_id_layout_as_cn() {
        let expected = PathBuf::from(r"C:\")
            .join("WeGameApps")
            .join("rail_apps")
            .join("VALORANT(2001715)")
            .join("live");
        let actual = live_root_from_process_path(&executable_under_live_root(&expected));

        assert_eq!(actual, Some(expected.clone()));
        assert_eq!(game_region_from_live_root(&expected), Some(GameRegion::Cn));
    }

    #[test]
    fn detects_wegame_app_id_layouts_without_fixed_parent_chain() {
        let live_roots = [
            PathBuf::from(r"S:\")
                .join("网络游戏")
                .join("无畏契约")
                .join("无畏契约(2001715)")
                .join("live"),
            PathBuf::from(r"S:\").join("无畏契约(2001715)").join("live"),
        ];

        for expected in live_roots {
            let actual = live_root_from_process_path(&executable_under_live_root(&expected));
            assert_eq!(actual, Some(expected));
        }
    }

    #[test]
    fn detects_wegame_apps_valorant_layout_as_cn() {
        let expected = PathBuf::from(r"D:\")
            .join("WeGameApps")
            .join("VALORANT")
            .join("live");
        let actual = live_root_from_process_path(&executable_under_live_root(&expected));

        assert_eq!(actual, Some(expected.clone()));
        assert_eq!(game_region_from_live_root(&expected), Some(GameRegion::Cn));
    }

    #[test]
    fn detects_wegame_rail_apps_valorant_layout_as_cn() {
        let expected = PathBuf::from(r"C:\Applications")
            .join("wegame")
            .join("wegameApps")
            .join("WeGameApps")
            .join("rail_apps")
            .join("valorant")
            .join("live");
        let actual = live_root_from_process_path(&executable_under_live_root(&expected));

        assert_eq!(actual, Some(expected.clone()));
        assert_eq!(game_region_from_live_root(&expected), Some(GameRegion::Cn));
    }

    #[test]
    fn rejects_valorant_live_root_from_unknown_publisher() {
        let live = PathBuf::from(r"D:\")
            .join("Unknown Publisher")
            .join("VALORANT")
            .join("live");

        assert_eq!(
            live_root_from_process_path(&executable_under_live_root(&live)),
            None
        );
    }

    #[test]
    fn rejects_rail_apps_valorant_layout_without_wegame_apps() {
        let live = PathBuf::from(r"D:\")
            .join("Unknown Publisher")
            .join("rail_apps")
            .join("VALORANT")
            .join("live");

        assert_eq!(
            live_root_from_process_path(&executable_under_live_root(&live)),
            None
        );
    }

    #[test]
    fn rejects_unrecognized_wegame_rail_app() {
        let path = PathBuf::from("D:")
            .join("WeGameApps")
            .join("rail_apps")
            .join("其他游戏(9999999)")
            .join("live")
            .join("VALORANT-Win64-Shipping.exe");

        assert_eq!(live_root_from_process_path(&path), None);
    }

    #[test]
    fn exact_window_mode_requires_consecutive_stable_observations() {
        let mut stable = StableWindowObservation::new(
            WindowExpectation::Exact {
                width: 1280,
                height: 882,
            },
            3,
        )
        .unwrap();
        let guide = Some(ProcessWindowState {
            client_width: 1280,
            client_height: 882,
        });

        assert!(!stable.observe(guide));
        assert!(!stable.observe(guide));
        assert!(!stable.observe(Some(ProcessWindowState {
            client_width: 1440,
            client_height: 1080,
        })));
        assert!(!stable.observe(guide));
        assert!(!stable.observe(guide));
        assert!(stable.observe(guide));
    }

    #[test]
    fn ready_window_requires_stable_substantial_client_area() {
        let mut stable = StableWindowObservation::new(WindowExpectation::Ready, 2).unwrap();
        assert!(!stable.observe(Some(ProcessWindowState {
            client_width: 320,
            client_height: 200,
        })));
        assert!(!stable.observe(Some(ProcessWindowState {
            client_width: 1280,
            client_height: 720,
        })));
        assert!(stable.observe(Some(ProcessWindowState {
            client_width: 1280,
            client_height: 720,
        })));
    }
}
