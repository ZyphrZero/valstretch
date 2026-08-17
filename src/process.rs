//! VALORANT 游戏进程检测。

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// VALORANT 游戏主进程名。
pub const VALORANT_PROCESS: &str = "VALORANT-Win64-Shipping.exe";

const LIVE_DIR: &str = "live";
const OFFICIAL_GAME_DIR: &str = "VALORANT";
const CN_PUBLISHER_DIR: &str = "Tencent Games";
const INTL_PUBLISHER_DIR: &str = "Riot Games";
const WEGAME_APPS_DIR: &str = "WeGameApps";
const WEGAME_RAIL_APPS_DIR: &str = "rail_apps";
const WEGAME_CN_GAME_DIRS: [&str; 2] = ["无畏契约(2001715)", "VALORANT(2001715)"];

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
    /// 进程可执行文件路径。某些网吧/虚拟化环境会拒绝或隐藏该路径，
    /// 这时仍保留进程用于显式区服绑定的自动路线。
    pub exe: Option<PathBuf>,
    pub live_root: Option<PathBuf>,
    pub region: Option<GameRegion>,
}

/// 进程监视器，内部复用一个 `System` 实例以减少开销。
pub struct ProcessWatcher {
    sys: System,
}

impl ProcessWatcher {
    pub fn new() -> Self {
        Self { sys: System::new() }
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

    /// 返回正在运行的 VALORANT 进程 PID / 路径，并尽力根据固定安装后缀判断区服。
    pub fn valorant_process(&mut self) -> Option<ValorantProcess> {
        self.valorant_processes().into_iter().next()
    }

    /// 返回全部正在运行的 VALORANT 进程，按 PID 稳定排序。
    ///
    /// 传统 cfg 自动路线仍按进程路径识别区服；禁用 Monitor 自动路线使用显式绑定时，
    /// 即使路径不可读也可以继续获得进程 PID。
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

        let mut processes = pids
            .into_iter()
            .filter_map(|pid| {
                let process = self.sys.process(pid)?;
                let exe = process.exe().map(Path::to_path_buf);
                let live_root = exe.as_deref().and_then(live_root_from_process_path);
                let region = live_root.as_deref().and_then(game_region_from_live_root);
                Some(ValorantProcess {
                    pid: pid.as_u32(),
                    exe,
                    live_root,
                    region,
                })
            })
            .collect::<Vec<_>>();
        processes.sort_by_key(|process| process.pid);
        processes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessWindowState {
    pub client_width: u32,
    pub client_height: u32,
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

impl Default for ProcessWatcher {
    fn default() -> Self {
        Self::new()
    }
}

fn process_name_matches(actual: &str, expected: &str) -> bool {
    let bare = expected.strip_suffix(".exe").unwrap_or(expected);
    actual.eq_ignore_ascii_case(expected) || actual.eq_ignore_ascii_case(bare)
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
        EnumWindows, GetClientRect, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        GW_OWNER,
    };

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

#[cfg(not(windows))]
mod imp {
    use super::{DesktopCompositionSync, ProcessWindowState};
    use anyhow::{bail, Result};

    pub(super) fn largest_visible_process_window(_pid: u32) -> Result<Option<ProcessWindowState>> {
        bail!("VALORANT 游戏窗口探针仅支持 Windows")
    }

    pub(super) fn flush_desktop_composition() -> Result<DesktopCompositionSync> {
        bail!("桌面合成同步仅支持 Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
