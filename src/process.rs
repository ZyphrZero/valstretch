//! VALORANT 游戏进程检测。

use std::path::{Path, PathBuf};

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// VALORANT 游戏主进程名。
pub const VALORANT_PROCESS: &str = "VALORANT-Win64-Shipping.exe";

const LIVE_DIR: &str = "live";
const OFFICIAL_GAME_DIR: &str = "VALORANT";
const CN_PUBLISHER_DIR: &str = "Tencent Games";
const INTL_PUBLISHER_DIR: &str = "Riot Games";
const WEGAME_APPS_DIR: &str = "WeGameApps";
const WEGAME_RAIL_APPS_DIR: &str = "rail_apps";
const WEGAME_CN_GAME_DIR: &str = "无畏契约(2001715)";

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
    pub exe: PathBuf,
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

    /// 返回正在运行的 VALORANT 进程 PID / 路径，并根据固定安装后缀判断区服。
    pub fn valorant_process(&mut self) -> Option<ValorantProcess> {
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
            return None;
        }

        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );

        pids.into_iter().find_map(|pid| {
            let exe = self.sys.process(pid)?.exe()?.to_path_buf();
            let live_root = live_root_from_process_path(&exe);
            let region = live_root.as_deref().and_then(game_region_from_live_root);
            Some(ValorantProcess {
                pid: pid.as_u32(),
                exe,
                live_root,
                region,
            })
        })
    }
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
        let publisher = game_root.parent()?.file_name()?.to_string_lossy();
        return if publisher.eq_ignore_ascii_case(CN_PUBLISHER_DIR) {
            Some(GameRegion::Cn)
        } else if publisher.eq_ignore_ascii_case(INTL_PUBLISHER_DIR) {
            Some(GameRegion::Intl)
        } else {
            None
        };
    }

    let rail_apps = game_root.parent()?;
    let wegame_apps = rail_apps.parent()?;
    (game_dir.eq_ignore_ascii_case(WEGAME_CN_GAME_DIR)
        && rail_apps
            .file_name()?
            .to_string_lossy()
            .eq_ignore_ascii_case(WEGAME_RAIL_APPS_DIR)
        && wegame_apps
            .file_name()?
            .to_string_lossy()
            .eq_ignore_ascii_case(WEGAME_APPS_DIR))
    .then_some(GameRegion::Cn)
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
    fn rejects_unrecognized_wegame_rail_app() {
        let path = PathBuf::from("D:")
            .join("WeGameApps")
            .join("rail_apps")
            .join("其他游戏(9999999)")
            .join("live")
            .join("VALORANT-Win64-Shipping.exe");

        assert_eq!(live_root_from_process_path(&path), None);
    }
}
