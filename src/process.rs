//! VALORANT 游戏进程检测。

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

/// VALORANT 游戏主进程名。
pub const VALORANT_PROCESS: &str = "VALORANT-Win64-Shipping.exe";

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

        let bare = name.strip_suffix(".exe").unwrap_or(name);
        self.sys.processes().values().any(|p| {
            let pname = p.name().to_string_lossy();
            pname.eq_ignore_ascii_case(name) || pname.eq_ignore_ascii_case(bare)
        })
    }

    /// 便捷方法：检测 VALORANT 是否在运行。
    pub fn is_valorant_running(&mut self) -> bool {
        self.is_running(VALORANT_PROCESS)
    }
}

impl Default for ProcessWatcher {
    fn default() -> Self {
        Self::new()
    }
}
