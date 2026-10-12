//! GameUserSettings.ini 的查找、备份、还原与“真实拉伸”改写逻辑。
//!
//! 这一模块是纯逻辑、跨平台的，便于在任何系统上做单元测试。

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::process::GameRegion;
use anyhow::{bail, Context, Result};

/// VALORANT 用户级配置所在的相对路径片段。
const WINDOWS_CLIENT_SUBPATH: &[&str] = &["WindowsClient", "GameUserSettings.ini"];

/// Riot 帐户活跃标识文件，相对 Config 目录：`WindowsClient/RiotLocalMachine.ini`。
const RIOT_LOCAL_MACHINE_SUBPATH: &[&str] = &["WindowsClient", "RiotLocalMachine.ini"];

/// 这些键所在的节（section），用于在键缺失时补插。
const TARGET_SECTION: &str = "[/Script/Engine.GameUserSettings]";

/// 禁用 Monitor 自动路线的三个配置协作字段实际所在节。
const MONITOR_AUTO_TARGET_SECTION: &str = "[/Script/ShooterGame.ShooterGameUserSettings]";

/// `RiotLocalMachine.ini` 中 `LastKnownUser` 所在节。
const USER_INFO_SECTION: &str = "[UserInfo]";

/// 目标分辨率配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionConfig {
    pub width: u32,
    pub height: u32,
}

/// 禁用 Monitor 自动路线对某一区服配置的合规状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorAutoConfigStatus {
    RootNotConfigured,
    EffectiveConfigNotFound,
    ReadFailed,
    NonCompliant,
    Compliant,
}

/// 单个配置文本不满足自动路线协作目标的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorAutoContentIssue {
    MissingTargetSection,
    MissingKey {
        key: &'static str,
    },
    UnexpectedValue {
        key: &'static str,
        actual: String,
        expected: &'static str,
    },
}

/// 某一区服的 Monitor 自动路线配置检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorAutoConfigReport {
    pub status: MonitorAutoConfigStatus,
    pub files: Vec<PathBuf>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigPathAccessIssue {
    FileReadOnly,
    DirectoryReadOnly,
    FileAndDirectoryReadOnly,
    PermissionDenied,
    OtherFailure,
}

#[derive(Debug)]
struct ConfigPathAccessError {
    file: PathBuf,
    directory: PathBuf,
    issue: ConfigPathAccessIssue,
    operation: Option<String>,
    technical_detail: Option<String>,
}

impl fmt::Display for ConfigPathAccessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.issue {
            ConfigPathAccessIssue::FileReadOnly => write!(
                formatter,
                "配置文件为只读，无法修改；请取消“只读”属性后重试: {}",
                self.file.display()
            ),
            ConfigPathAccessIssue::DirectoryReadOnly => write!(
                formatter,
                "配置文件所在目录为只读，无法创建临时文件或替换配置；请取消该目录的“只读”属性后重试: {}",
                self.directory.display()
            ),
            ConfigPathAccessIssue::FileAndDirectoryReadOnly => write!(
                formatter,
                "配置文件和所在目录均为只读，无法修改配置；请取消两者的“只读”属性后重试: 文件 {}；目录 {}",
                self.file.display(),
                self.directory.display()
            ),
            ConfigPathAccessIssue::PermissionDenied => write!(
                formatter,
                "{} {} 时被 Windows 拒绝访问: {}",
                self.operation.as_deref().unwrap_or("访问配置文件"),
                self.file.display(),
                self.technical_detail.as_deref().unwrap_or("权限不足")
            ),
            ConfigPathAccessIssue::OtherFailure => write!(
                formatter,
                "{} {} 失败: {}",
                self.operation.as_deref().unwrap_or("访问配置文件"),
                self.file.display(),
                self.technical_detail.as_deref().unwrap_or("未知错误")
            ),
        }
    }
}

impl std::error::Error for ConfigPathAccessError {}

/// 把配置路径访问错误转换为适合 Toast/UI 的分层文案。
///
/// 完整的 `anyhow` 错误链仍应写入运行日志；这里仅提取用户需要处理的对象、原因和步骤，
/// 避免把调用层级和回滚细节挤在同一段文字里。
pub fn format_config_error_for_user(error: &anyhow::Error) -> Option<String> {
    let access = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<ConfigPathAccessError>())?;
    let reason = match access.issue {
        ConfigPathAccessIssue::FileReadOnly => "配置文件带有“只读”属性。",
        ConfigPathAccessIssue::DirectoryReadOnly => "配置文件所在目录带有“只读”属性。",
        ConfigPathAccessIssue::FileAndDirectoryReadOnly => "配置文件和所在目录都带有“只读”属性。",
        ConfigPathAccessIssue::PermissionDenied => "Windows 拒绝访问该配置文件或所在目录。",
        ConfigPathAccessIssue::OtherFailure => "ValStretch 未能完成配置文件操作。",
    };
    let mut message = format!("需要处理：\n- 配置文件：{}", access.file.display());
    if access.issue != ConfigPathAccessIssue::FileReadOnly {
        message.push_str(&format!("\n- 所在目录：{}", access.directory.display()));
    }
    let second_step = match access.issue {
        ConfigPathAccessIssue::FileReadOnly
        | ConfigPathAccessIssue::DirectoryReadOnly
        | ConfigPathAccessIssue::FileAndDirectoryReadOnly => {
            "在资源管理器中打开上面列出的对象，在“属性”中取消“只读”。"
        }
        ConfigPathAccessIssue::PermissionDenied | ConfigPathAccessIssue::OtherFailure => {
            "确认当前 Windows 用户的写入权限允许修改上面列出的对象，并检查磁盘剩余空间。"
        }
    };
    message.push_str(&format!(
        "\n原因：{reason}\n处理步骤：\n1. 完全退出 VALORANT 和 Riot Client。\n2. {second_step}\n3. 若仍失败，请确认安全软件或同步软件没有锁定该文件；不要给整个游戏目录开放“所有人”完全控制权限。\n技术详情：{access}"
    ));
    Some(message)
}

fn config_path_operation_error(
    path: &Path,
    operation: impl Into<String>,
    error: &anyhow::Error,
) -> ConfigPathAccessError {
    let issue = if error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<io::Error>())
        .any(|error| error.kind() == io::ErrorKind::PermissionDenied)
    {
        ConfigPathAccessIssue::PermissionDenied
    } else {
        ConfigPathAccessIssue::OtherFailure
    };
    ConfigPathAccessError {
        file: path.to_path_buf(),
        directory: path.parent().unwrap_or(path).to_path_buf(),
        issue,
        operation: Some(operation.into()),
        technical_detail: Some(format!("{error:#}")),
    }
}

fn config_path_io_error(
    path: &Path,
    operation: impl Into<String>,
    error: io::Error,
) -> ConfigPathAccessError {
    let issue = if error.kind() == io::ErrorKind::PermissionDenied {
        ConfigPathAccessIssue::PermissionDenied
    } else {
        ConfigPathAccessIssue::OtherFailure
    };
    ConfigPathAccessError {
        file: path.to_path_buf(),
        directory: path.parent().unwrap_or(path).to_path_buf(),
        issue,
        operation: Some(operation.into()),
        technical_detail: Some(error.to_string()),
    }
}

impl MonitorAutoConfigReport {
    pub fn is_compliant(&self) -> bool {
        self.status == MonitorAutoConfigStatus::Compliant
    }
}

impl ResolutionConfig {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// VALORANT 安装根目录到用户配置（Config）目录的旧布局相对路径。
const INSTALL_CONFIG_SUBPATH: &[&str] = &["live", "ShooterGame", "Saved", "Config"];

/// 用户直接选择 `live` 目录时的配置相对路径。
const LIVE_CONFIG_SUBPATH: &[&str] = &["ShooterGame", "Saved", "Config"];

/// 国际服常见的本地数据目录布局：`%LOCALAPPDATA%\VALORANT\Saved\Config`。
const LOCAL_DATA_CONFIG_SUBPATH: &[&str] = &["Saved", "Config"];

/// 用户直接选择 `Saved` 目录时的配置相对路径。
const SAVED_CONFIG_SUBPATH: &[&str] = &["Config"];

/// 自动检测发现到的国服游戏目录 / 国际服本地配置数据目录。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscoveredInstallRoots {
    pub cn: Option<PathBuf>,
    pub intl: Option<PathBuf>,
}

/// 由 VALORANT 安装根目录拼出其旧布局 Config 目录。
///
/// 用户只提供 VALORANT 的绝对安装路径（如 `F:\Tencent Games\VALORANT`），
/// 其余 `live\ShooterGame\Saved\Config` 在此固定拼接。
pub fn config_dir(valorant_root: &Path) -> PathBuf {
    join_path(valorant_root, INSTALL_CONFIG_SUBPATH)
}

/// 返回会被扫描的候选 Config 目录。
///
/// 支持：
/// - 国服/旧布局游戏根：`...\VALORANT\live\ShooterGame\Saved\Config`
/// - 用户直接选择 `live` 目录：`...\live\ShooterGame\Saved\Config`
/// - 国际服本地数据根：`%LOCALAPPDATA%\VALORANT\Saved\Config`
/// - 用户直接选择 `Saved` 或 `Config` 目录
pub fn config_dirs(valorant_root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for subpath in [
        INSTALL_CONFIG_SUBPATH,
        LIVE_CONFIG_SUBPATH,
        LOCAL_DATA_CONFIG_SUBPATH,
        SAVED_CONFIG_SUBPATH,
    ] {
        push_unique(&mut dirs, join_path(valorant_root, subpath));
    }
    push_unique(&mut dirs, valorant_root.to_path_buf());
    dirs
}

/// 扫描本地磁盘发现国服游戏目录，并检查国际服本地配置数据目录。
///
/// 国服匹配本地盘根目录五层范围内的官方或 WeGame 安装布局；
/// 国际服配置通常固定在当前用户的 `%LOCALAPPDATA%\VALORANT`。
pub fn discover_install_roots() -> DiscoveredInstallRoots {
    DiscoveredInstallRoots {
        cn: discover_cn_install_root(),
        intl: discover_intl_install_root(),
    }
}

const CN_PUBLISHER_DIR: &str = "Tencent Games";
const CN_LIVE_SUBPATH: &[&str] = &["VALORANT", "live"];
const CN_WEGAME_APPS_DIR: &str = "WeGameApps";
const CN_WEGAME_RAIL_APPS_DIR: &str = "rail_apps";
const CN_WEGAME_GAME_DIRS: [&str; 3] = ["无畏契约(2001715)", "VALORANT(2001715)", "VALORANT"];
// 与 process.rs 区服判定的布局对齐：中文目录名和带应用 ID 的 WeGame 目录不依赖
// 固定父级——网吧管理系统（顺网/网维等）常把游戏目录重排到自有分类目录下。
// 不带 ID 后缀的 `VALORANT\live` 与国际服官方布局歧义，仍只认
// Tencent Games 或 WeGameApps\rail_apps 父链之下的。
const CN_GAME_DIRS_ANY_PARENT: [&str; 3] = ["无畏契约", "无畏契约(2001715)", "VALORANT(2001715)"];
const CN_SEARCH_MAX_DEPTH: usize = 5;

fn is_traversable_dir(entry: &fs::DirEntry) -> bool {
    let Ok(file_type) = entry.file_type() else {
        return false;
    };
    if !file_type.is_dir() || file_type.is_symlink() {
        return false;
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

        fs::symlink_metadata(entry.path())
            .map(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
            .unwrap_or(false)
    }

    #[cfg(not(windows))]
    true
}

fn scan_cn_install_root(root: &Path, stopped: &std::sync::atomic::AtomicBool) -> Option<PathBuf> {
    use std::collections::VecDeque;
    use std::sync::atomic::Ordering;

    let mut pending = VecDeque::from([(root.to_path_buf(), 0usize)]);
    while let Some((dir, depth)) = pending.pop_front() {
        if stopped.load(Ordering::Relaxed) {
            return None;
        }

        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if stopped.load(Ordering::Relaxed) {
                return None;
            }
            if !is_traversable_dir(&entry) {
                continue;
            }

            let path = entry.path();
            let entry_name = entry.file_name();
            let entry_name = entry_name.to_string_lossy();
            if entry_name.eq_ignore_ascii_case(CN_PUBLISHER_DIR) {
                let live = join_path(&path, CN_LIVE_SUBPATH);
                if live.is_dir() {
                    return Some(live);
                }
            } else if entry_name.eq_ignore_ascii_case(CN_WEGAME_APPS_DIR) {
                for game_dir in CN_WEGAME_GAME_DIRS {
                    let live = join_path(&path, &[CN_WEGAME_RAIL_APPS_DIR, game_dir, "live"]);
                    if live.is_dir() {
                        return Some(live);
                    }
                }
            } else if CN_GAME_DIRS_ANY_PARENT
                .iter()
                .any(|game_dir| entry_name.eq_ignore_ascii_case(game_dir))
            {
                let live = join_path(&path, &["live"]);
                if live.is_dir() {
                    return Some(live);
                }
            }
            let child_depth = depth + 1;
            if child_depth < CN_SEARCH_MAX_DEPTH {
                pending.push_back((path, child_depth));
            }
        }
    }

    None
}

fn find_cn_install_root_in(scan_roots: &[PathBuf]) -> Option<PathBuf> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};

    if scan_roots.len() == 1 {
        return scan_cn_install_root(&scan_roots[0], &AtomicBool::new(false));
    }

    let stopped = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = mpsc::channel();
    std::thread::scope(|scope| {
        for root in scan_roots {
            let stopped = stopped.clone();
            let sender = sender.clone();
            scope.spawn(move || {
                if let Some(found) = scan_cn_install_root(root, &stopped) {
                    if !stopped.swap(true, Ordering::Relaxed) {
                        let _ = sender.send(found);
                    }
                }
            });
        }
        drop(sender);
        receiver.recv().ok()
    })
}

#[cfg(windows)]
pub fn discover_cn_install_root() -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};

    let mask = unsafe { GetLogicalDrives() };
    let mut roots = Vec::new();
    for index in 0..26 {
        if mask & (1 << index) == 0 {
            continue;
        }

        let letter = (b'A' + index as u8) as char;
        let root = format!("{letter}:\\");
        let root_w: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let drive_type = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
        if drive_type == DRIVE_FIXED || drive_type == DRIVE_REMOVABLE {
            roots.push(PathBuf::from(root));
        }
    }

    find_cn_install_root_in(&roots)
}

#[cfg(not(windows))]
pub fn discover_cn_install_root() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub fn discover_intl_install_root() -> Option<PathBuf> {
    let root = dirs::data_local_dir()?.join("VALORANT");
    root.is_dir().then_some(root)
}

#[cfg(not(windows))]
pub fn discover_intl_install_root() -> Option<PathBuf> {
    None
}

fn join_path(base: &Path, segments: &[&str]) -> PathBuf {
    let mut p = base.to_path_buf();
    for seg in segments {
        p.push(seg);
    }
    p
}

fn push_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|p| p == &path) {
        paths.push(path);
    }
}

/// 查找候选 Config 目录下、指定区服「游戏实际加载的」`GameUserSettings.ini`。
///
/// - 国服：账户快照目录 `<GUID>\WindowsClient\GameUserSettings.ini`（按
///   `RiotLocalMachine.ini` 的 `LastKnownUser` 匹配，前缀覆盖 `-ap` 等后缀）。
/// - 国际服：UE4 标准顶层位置 `WindowsClient\GameUserSettings.ini`。
///
/// 稳定排序、去重。
pub fn find_ini_files(valorant_root: &Path, region: GameRegion) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();

    for config_root in config_dirs(valorant_root) {
        found.extend(find_ini_files_in_config_dir(&config_root, region));
    }

    found.sort();
    found.dedup();
    found
}

/// Monitor 自动路线需要保持合规的配置集合。
///
/// 国服以账户快照作为生效配置，同时维护顶层 `WindowsClient` 同步文件，避免游戏
/// 周期把顶层的宽屏状态重新传播到账户快照。国际服仍只使用标准顶层配置。
fn find_monitor_auto_ini_files(valorant_root: &Path, region: GameRegion) -> Vec<PathBuf> {
    let mut found = find_ini_files(valorant_root, region);
    if region != GameRegion::Cn || found.is_empty() {
        return found;
    }

    for config_root in config_dirs(valorant_root) {
        let top_level = join_path(&config_root, WINDOWS_CLIENT_SUBPATH);
        if top_level.is_file() {
            push_unique(&mut found, top_level);
        }
    }
    found.sort();
    found.dedup();
    found
}

/// 读取 `<config_root>/WindowsClient/RiotLocalMachine.ini`，返回 `[UserInfo]` 节下
/// `LastKnownUser` 指向的账户 UUID。
///
/// 文件缺失、无 `[UserInfo]` 节或无 `LastKnownUser` 键时返回 `None`。
fn last_known_user(config_root: &Path) -> Option<String> {
    let ini = join_path(config_root, RIOT_LOCAL_MACHINE_SUBPATH);
    let content = fs::read_to_string(&ini).ok()?;

    let mut in_section = false;
    for raw in content.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_section = line == USER_INFO_SECTION;
            continue;
        }
        if in_section {
            if let Some(value) = line.strip_prefix("LastKnownUser=") {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

fn find_ini_files_in_config_dir(config_root: &Path, region: GameRegion) -> Vec<PathBuf> {
    match region {
        // 国服：账户快照目录（按 LastKnownUser 匹配）。
        GameRegion::Cn => find_account_snapshot_ini(config_root),
        // 国际服：UE4 标准顶层位置。
        GameRegion::Intl => {
            let ini = join_path(config_root, WINDOWS_CLIENT_SUBPATH);
            if ini.is_file() {
                vec![ini]
            } else {
                Vec::new()
            }
        }
    }
}

/// 国服：返回 `LastKnownUser` 指向的账户快照目录下的 `GameUserSettings.ini`。
///
/// 仅匹配「目录名以 LastKnownUser 为前缀」的账户快照（同时覆盖 uuid 与 uuid-ap
/// 等后缀变体）。读不到 `LastKnownUser` 时返回空（稳定排序）。
fn find_account_snapshot_ini(config_root: &Path) -> Vec<PathBuf> {
    let Some(user) = last_known_user(config_root) else {
        return Vec::new();
    };

    let Ok(entries) = fs::read_dir(config_root) else {
        return Vec::new();
    };

    let mut found: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // 仅匹配「目录名以 LastKnownUser 为前缀」的账户快照（同时覆盖 uuid 与 uuid-ap）。
        let is_account_dir = path.is_dir()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with(&user));
        if !is_account_dir {
            continue;
        }

        let mut ini = path;
        for seg in WINDOWS_CLIENT_SUBPATH {
            ini.push(seg);
        }
        if ini.is_file() {
            found.push(ini);
        }
    }

    found.sort();
    found
}

/// 检查所选区服当前生效的配置是否满足禁用 Monitor 自动路线的协作目标。
///
/// 本检查读取账户实际生效配置，以及国服用于跨游戏周期同步的顶层配置；不检查
/// 分辨率、窗口位置或 `PreferredFullscreenMode` 等原 cfg 路线字段。
pub fn inspect_monitor_auto_config(
    valorant_root: &Path,
    region: GameRegion,
) -> MonitorAutoConfigReport {
    inspect_monitor_auto_config_with_targets(valorant_root, region, 1, true)
}

/// 检查禁用 Monitor 自动路线所选的窗口模式和填充目标。
pub fn inspect_monitor_auto_config_with_targets(
    valorant_root: &Path,
    region: GameRegion,
    fullscreen_mode: i32,
    fill: bool,
) -> MonitorAutoConfigReport {
    if valorant_root.as_os_str().is_empty() {
        return MonitorAutoConfigReport {
            status: MonitorAutoConfigStatus::RootNotConfigured,
            files: Vec::new(),
            diagnostics: vec!["未设置区服目录".to_string()],
        };
    }

    let files = find_monitor_auto_ini_files(valorant_root, region);
    if files.is_empty() {
        return MonitorAutoConfigReport {
            status: MonitorAutoConfigStatus::EffectiveConfigNotFound,
            files,
            diagnostics: vec!["未找到游戏实际使用的 GameUserSettings.ini".to_string()],
        };
    }

    let mut diagnostics = Vec::new();
    let mut read_failed = false;
    let mut non_compliant = false;
    for path in &files {
        match fs::read_to_string(path) {
            Ok(content) => {
                for issue in
                    monitor_auto_content_issues_with_targets(&content, fullscreen_mode, fill)
                {
                    non_compliant = true;
                    diagnostics.push(format!(
                        "{}: {}",
                        path.display(),
                        format_monitor_auto_issue(&issue)
                    ));
                }
            }
            Err(error) => {
                read_failed = true;
                diagnostics.push(format!("读取 {} 失败: {error}", path.display()));
            }
        }
    }

    let status = if read_failed {
        MonitorAutoConfigStatus::ReadFailed
    } else if non_compliant {
        MonitorAutoConfigStatus::NonCompliant
    } else {
        MonitorAutoConfigStatus::Compliant
    };
    MonitorAutoConfigReport {
        status,
        files,
        diagnostics,
    }
}

/// 返回配置文本中不满足 Monitor 自动路线协作目标的精确字段。
pub fn monitor_auto_content_issues(content: &str) -> Vec<MonitorAutoContentIssue> {
    monitor_auto_content_issues_with_targets(content, 1, true)
}

/// 返回配置文本中不满足指定 Monitor 自动路线协作目标的精确字段。
pub fn monitor_auto_content_issues_with_targets(
    content: &str,
    fullscreen_mode: i32,
    fill: bool,
) -> Vec<MonitorAutoContentIssue> {
    let newline = detect_newline(content);
    let lines = content.split(newline).collect::<Vec<_>>();
    let Some((start, end)) = section_bounds(&lines, MONITOR_AUTO_TARGET_SECTION) else {
        return vec![MonitorAutoContentIssue::MissingTargetSection];
    };

    let mut issues = Vec::new();
    let fullscreen_expected = match fullscreen_mode {
        0 => "0",
        1 => "1",
        _ => {
            return vec![MonitorAutoContentIssue::UnexpectedValue {
                key: "FullscreenMode",
                actual: fullscreen_mode.to_string(),
                expected: "0 or 1",
            }]
        }
    };
    let letterbox_expected = if fill { "False" } else { "True" };
    for (key, expected, required) in [
        ("bShouldLetterbox", letterbox_expected, true),
        ("bLastConfirmedShouldLetterbox", letterbox_expected, true),
        ("FullscreenMode", fullscreen_expected, true),
    ] {
        let values = lines[start + 1..end]
            .iter()
            .filter_map(|line| key_value(line, key))
            .collect::<Vec<_>>();
        if values.is_empty() {
            if required {
                issues.push(MonitorAutoContentIssue::MissingKey { key });
            }
            continue;
        }
        for actual in values {
            if actual != expected {
                issues.push(MonitorAutoContentIssue::UnexpectedValue {
                    key,
                    actual: actual.to_string(),
                    expected,
                });
            }
        }
    }
    issues
}

/// 纯函数：只修正 Monitor 自动路线协作字段。
///
/// 目标节存在但三个协作字段缺失时插入字段；窗口模式和填充值由调用方指定。
/// 同时清理旧版本误写到 Engine 配置节的三个精确键。分辨率、窗口位置、确认模式
/// 和偏好模式均保持不变。目标节整体缺失时返回带配置生成步骤的引导错误。
pub fn repair_monitor_auto_content(content: &str) -> Result<String> {
    repair_monitor_auto_content_with_targets(content, 1, true)
}

/// 纯函数：按指定的窗口模式和填充目标修正协作字段。
pub fn repair_monitor_auto_content_with_targets(
    content: &str,
    fullscreen_mode: i32,
    fill: bool,
) -> Result<String> {
    let fullscreen_value = match fullscreen_mode {
        0 => "0",
        1 => "1",
        other => bail!("自动 cfg 窗口模式无效：{other}，只能是 0（全屏）或 1（全屏窗口）"),
    };
    let letterbox_value = if fill { "False" } else { "True" };
    let newline = detect_newline(content);
    let mut lines = content
        .split(newline)
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let Some((start, end)) = section_bounds_owned(&lines, MONITOR_AUTO_TARGET_SECTION) else {
        bail!("{}", missing_monitor_auto_target_section_guidance());
    };

    let mut has_should_letterbox = false;
    let mut has_confirmed_letterbox = false;
    let mut has_fullscreen_mode = false;
    for line in &mut lines[start + 1..end] {
        if is_key_line(line, "bShouldLetterbox") {
            *line = format!("bShouldLetterbox={letterbox_value}");
            has_should_letterbox = true;
        } else if is_key_line(line, "bLastConfirmedShouldLetterbox") {
            *line = format!("bLastConfirmedShouldLetterbox={letterbox_value}");
            has_confirmed_letterbox = true;
        } else if is_key_line(line, "FullscreenMode") {
            *line = format!("FullscreenMode={fullscreen_value}");
            has_fullscreen_mode = true;
        }
    }

    let mut insert_at = start + 1;
    if !has_should_letterbox {
        lines.insert(insert_at, format!("bShouldLetterbox={letterbox_value}"));
        insert_at += 1;
    }
    if !has_confirmed_letterbox {
        lines.insert(
            insert_at,
            format!("bLastConfirmedShouldLetterbox={letterbox_value}"),
        );
        insert_at += 1;
    }
    if !has_fullscreen_mode {
        lines.insert(insert_at, format!("FullscreenMode={fullscreen_value}"));
    }

    if let Some((engine_start, engine_end)) = section_bounds_owned(&lines, TARGET_SECTION) {
        for index in (engine_start + 1..engine_end).rev() {
            if is_monitor_auto_gate_key(&lines[index]) {
                lines.remove(index);
            }
        }
    }

    Ok(lines.join(newline))
}

/// 永久修正所选区服的所有生效配置，并立即重新读取生成合规报告。
///
/// 不创建 `.valbak`。所有原文先保存在内存中；任一写入失败时逆序回写此前已修改
/// 的文件，并把写入和回滚错误合并返回。
pub fn repair_monitor_auto_config_files(
    valorant_root: &Path,
    region: GameRegion,
) -> Result<MonitorAutoConfigReport> {
    let files = find_monitor_auto_ini_files(valorant_root, region);
    if files.is_empty() {
        bail!("未找到所选区服实际使用的 GameUserSettings.ini");
    }
    repair_monitor_auto_files_with(&files, write_text_atomic)?;
    let report = inspect_monitor_auto_config(valorant_root, region);
    if !report.is_compliant() {
        bail!(
            "配置写入后重新检查仍未通过: {}",
            report.diagnostics.join("; ")
        );
    }
    Ok(report)
}

/// 永久修正所选区服的所有生效配置，并按指定目标重新检查。
pub fn repair_monitor_auto_config_files_with_targets(
    valorant_root: &Path,
    region: GameRegion,
    fullscreen_mode: i32,
    fill: bool,
) -> Result<MonitorAutoConfigReport> {
    let files = find_monitor_auto_ini_files(valorant_root, region);
    if files.is_empty() {
        bail!("未找到所选区服实际使用的 GameUserSettings.ini");
    }
    repair_monitor_auto_files_with_targets(&files, fullscreen_mode, fill, write_text_atomic)?;
    let report =
        inspect_monitor_auto_config_with_targets(valorant_root, region, fullscreen_mode, fill);
    if !report.is_compliant() {
        bail!(
            "配置写入后重新检查仍未通过: {}",
            report.diagnostics.join("; ")
        );
    }
    Ok(report)
}

fn repair_monitor_auto_files_with<F>(files: &[PathBuf], write: F) -> Result<()>
where
    F: FnMut(&Path, &str) -> Result<()>,
{
    repair_monitor_auto_files_with_targets(files, 1, true, write)
}

fn repair_monitor_auto_files_with_targets<F>(
    files: &[PathBuf],
    fullscreen_mode: i32,
    fill: bool,
    mut write: F,
) -> Result<()>
where
    F: FnMut(&Path, &str) -> Result<()>,
{
    let mut changes = Vec::with_capacity(files.len());
    for path in files {
        let original = fs::read_to_string(path)
            .map_err(|error| config_path_io_error(path, "读取配置文件", error))?;
        let repaired = repair_monitor_auto_content_with_targets(&original, fullscreen_mode, fill)
            .with_context(|| format!("生成 {} 的合规配置失败", path.display()))?;
        changes.push((path.clone(), original, repaired));
    }

    for (path, original, repaired) in &changes {
        if original != repaired {
            ensure_config_path_writable(path, true)?;
        }
    }

    let mut written: Vec<usize> = Vec::new();
    for (change_index, (path, original, repaired)) in changes.iter().enumerate() {
        if original == repaired {
            continue;
        }
        if let Err(write_error) = write(path, repaired) {
            let write_error = anyhow::Error::new(config_path_operation_error(
                path,
                "写入配置文件",
                &write_error,
            ));
            let mut rollback_errors = Vec::new();
            for written_index in written.into_iter().rev() {
                let (written_path, written_original, _) = &changes[written_index];
                if let Err(error) = write(written_path, written_original) {
                    rollback_errors
                        .push(format!("回滚 {} 失败: {error:#}", written_path.display()));
                }
            }
            if rollback_errors.is_empty() {
                return Err(write_error)
                    .with_context(|| format!("写入 {} 失败；此前修改已回滚", path.display()));
            }
            return Err(write_error).with_context(|| {
                format!(
                    "写入 {} 失败，且此前修改未能全部回滚：{}",
                    path.display(),
                    rollback_errors.join("；")
                )
            });
        }
        written.push(change_index);
    }
    Ok(())
}

fn ensure_config_path_writable(path: &Path, require_directory_write: bool) -> Result<()> {
    let file_readonly = fs::metadata(path)
        .map_err(|error| config_path_io_error(path, "读取配置文件属性", error))?
        .permissions()
        .readonly();
    let directory = path
        .parent()
        .with_context(|| format!("配置文件没有所在目录: {}", path.display()))?;
    let directory_readonly = if require_directory_write {
        fs::metadata(directory)
            .map_err(|error| {
                config_path_io_error(
                    path,
                    format!("读取配置目录属性（{}）", directory.display()),
                    error,
                )
            })?
            .permissions()
            .readonly()
    } else {
        false
    };

    let issue = match (file_readonly, directory_readonly) {
        (true, true) => Some(ConfigPathAccessIssue::FileAndDirectoryReadOnly),
        (true, false) => Some(ConfigPathAccessIssue::FileReadOnly),
        (false, true) => Some(ConfigPathAccessIssue::DirectoryReadOnly),
        (false, false) => None,
    };
    if let Some(issue) = issue {
        return Err(ConfigPathAccessError {
            file: path.to_path_buf(),
            directory: directory.to_path_buf(),
            issue,
            operation: None,
            technical_detail: None,
        }
        .into());
    }
    Ok(())
}

fn section_bounds(lines: &[&str], section: &str) -> Option<(usize, usize)> {
    let start = lines.iter().position(|line| line.trim() == section)?;
    let end = lines[start + 1..]
        .iter()
        .position(|line| {
            let trimmed = line.trim();
            trimmed.starts_with('[') && trimmed.ends_with(']')
        })
        .map(|offset| start + 1 + offset)
        .unwrap_or(lines.len());
    Some((start, end))
}

fn section_bounds_owned(lines: &[String], section: &str) -> Option<(usize, usize)> {
    let borrowed = lines.iter().map(String::as_str).collect::<Vec<_>>();
    section_bounds(&borrowed, section)
}

fn is_monitor_auto_gate_key(line: &str) -> bool {
    is_key_line(line, "bShouldLetterbox")
        || is_key_line(line, "bLastConfirmedShouldLetterbox")
        || is_key_line(line, "FullscreenMode")
}

fn key_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    if !is_key_line(line, key) {
        return None;
    }
    line.trim_start()
        .split_once('=')
        .map(|(_, value)| value.trim())
}

fn format_monitor_auto_issue(issue: &MonitorAutoContentIssue) -> String {
    match issue {
        MonitorAutoContentIssue::MissingTargetSection => {
            missing_monitor_auto_target_section_guidance()
        }
        MonitorAutoContentIssue::MissingKey { key } => format!("缺少 {key}"),
        MonitorAutoContentIssue::UnexpectedValue {
            key,
            actual,
            expected,
        } => format!("{key}={actual}，要求 {expected}"),
    }
}

fn missing_monitor_auto_target_section_guidance() -> String {
    format!(
        "缺少目标配置节 {MONITOR_AUTO_TARGET_SECTION}。不要手工添加该配置节；请完全退出 VALORANT 和 Riot Client，将当前 GameUserSettings.ini 重命名为 GameUserSettings.ini.broken 备份。然后启动一次对应区服 VALORANT，进入主界面并保存任意一项游戏设置，再正常退出游戏，等待配置生成完成后重新开启自动模式。"
    )
}

fn write_text_atomic(path: &Path, content: &str) -> Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("配置文件名不是有效 UTF-8")?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = path.with_file_name(format!(".{file_name}.{}.{}.tmp", std::process::id(), nonce));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .with_context(|| format!("创建临时配置失败: {}", temp.display()))?;
        file.write_all(content.as_bytes())
            .with_context(|| format!("写入临时配置失败: {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("刷新临时配置失败: {}", temp.display()))?;
        replace_file(&temp, path)
    })();
    if result.is_err() && temp.exists() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let from = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let to = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .context("原子替换 GameUserSettings.ini 失败")
    }
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> Result<()> {
    fs::rename(from, to)
        .with_context(|| format!("原子替换配置失败: {} -> {}", from.display(), to.display()))
}

/// 返回某个 ini 文件对应的备份路径（追加 `.valbak` 后缀）。
pub fn backup_path(ini: &Path) -> PathBuf {
    let mut name = ini
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".valbak");
    let mut p = ini.to_path_buf();
    p.set_file_name(name);
    p
}

/// 创建备份。若备份已存在则保留原备份（视为最初的“原始配置”），返回 `Ok(false)`。
/// 新建备份成功返回 `Ok(true)`。
pub fn create_backup(ini: &Path) -> io::Result<bool> {
    let bak = backup_path(ini);
    if bak.is_file() {
        return Ok(false);
    }
    fs::copy(ini, &bak)?;
    Ok(true)
}

/// 从备份还原原始配置。备份不存在时返回 `Ok(false)`。
pub fn restore_backup(ini: &Path) -> Result<bool> {
    crate::diagnostics::observe(
        "restore_config_backup",
        serde_json::json!({"path":ini}),
        || restore_backup_inner(ini),
    )
}

fn restore_backup_inner(ini: &Path) -> Result<bool> {
    let bak = backup_path(ini);
    if !bak.is_file() {
        return Ok(false);
    }
    ensure_config_path_writable(ini, false)?;
    fs::copy(&bak, ini).map_err(|error| config_path_io_error(ini, "从备份恢复配置", error))?;
    Ok(true)
}

/// 读取文件 -> 改写为拉伸配置 -> 写回。
pub fn apply_to_file(ini: &Path, cfg: &ResolutionConfig) -> io::Result<()> {
    let content = fs::read_to_string(ini)?;
    let new_content = apply_stretched(&content, cfg);
    fs::write(ini, new_content)
}

/// 对单个 ini 先备份（保留最早的原始配置）再改写为拉伸配置。
pub fn apply_with_backup(ini: &Path, cfg: &ResolutionConfig) -> Result<()> {
    crate::diagnostics::observe(
        "apply_config_with_backup",
        serde_json::json!({"path":ini,"width":cfg.width,"height":cfg.height}),
        || apply_with_backup_inner(ini, cfg),
    )
}

fn apply_with_backup_inner(ini: &Path, cfg: &ResolutionConfig) -> Result<()> {
    // 直接改写现有 ini 只需要文件可写；若备份创建受目录 ACL、安全软件或磁盘状态阻止，
    // 让真实 I/O 错误进入统一的 PermissionDenied/OtherFailure 分类，避免仅凭目录属性误判。
    ensure_config_path_writable(ini, false)?;
    create_backup(ini).map_err(|error| config_path_io_error(ini, "创建原始配置备份", error))?;
    apply_to_file(ini, cfg).map_err(|error| config_path_io_error(ini, "写入拉伸配置", error))?;
    Ok(())
}

/// 纯函数：把一段 ini 文本改写成“真实拉伸”配置。
///
/// 具体修改：
/// 1. ResolutionSizeX / Y、LastUserConfirmedResolutionSizeX / Y -> 目标分辨率
/// 2. WindowPosX / WindowPosY -> 0（窗口对齐左上角，桌面切到目标分辨率后正好铺满）
/// 3. bShouldLetterbox / bLastConfirmedShouldLetterbox -> False
/// 4. bUseDynamicResolution -> False
/// 5. LastConfirmedFullscreenMode / PreferredFullscreenMode -> 2
/// 6. 在 HDRDisplayOutputNits 之后补一行 FullscreenMode=2（若已存在则直接置 2）
///
/// 该函数是幂等的：重复执行结果一致。会保留原文件的换行风格（CRLF/LF）。
pub fn apply_stretched(content: &str, cfg: &ResolutionConfig) -> String {
    let newline = detect_newline(content);
    let mut lines: Vec<String> = content.split(newline).map(|s| s.to_string()).collect();

    let w = cfg.width.to_string();
    let h = cfg.height.to_string();

    // 直接置值即可的键：存在则改、不存在则补到目标节内。
    for (key, val) in [
        ("ResolutionSizeX", w.as_str()),
        ("ResolutionSizeY", h.as_str()),
        ("LastUserConfirmedResolutionSizeX", w.as_str()),
        ("LastUserConfirmedResolutionSizeY", h.as_str()),
        ("WindowPosX", "0"),
        ("WindowPosY", "0"),
        ("bShouldLetterbox", "False"),
        ("bLastConfirmedShouldLetterbox", "False"),
        ("bUseDynamicResolution", "False"),
        ("LastConfirmedFullscreenMode", "2"),
        ("PreferredFullscreenMode", "2"),
    ] {
        ensure_key(&mut lines, key, val);
    }

    // FullscreenMode：存在则置 2；否则插入到 HDRDisplayOutputNits 之后（无锚点时回落到目标节）。
    ensure_key_after(&mut lines, "FullscreenMode", "2", "HDRDisplayOutputNits");

    lines.join(newline)
}

/// 判断文本使用的换行符。
fn detect_newline(content: &str) -> &'static str {
    if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// 判断某一行是否为指定键的赋值行（`key = value`），允许前导空白，跳过注释。
fn is_key_line(line: &str, key: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with(';') || trimmed.starts_with('#') {
        return false;
    }
    match trimmed.find('=') {
        Some(idx) => trimmed[..idx].trim_end() == key,
        None => false,
    }
}

/// 把已存在的键设置为指定值；存在并修改成功返回 true，键不存在返回 false。
fn set_key(lines: &mut [String], key: &str, value: &str) -> bool {
    for line in lines.iter_mut() {
        if is_key_line(line, key) {
            *line = format!("{key}={value}");
            return true;
        }
    }
    false
}

/// 把一行 `key=value` 插入到目标节声明之后；节不存在则追加到末尾。
fn insert_in_section(lines: &mut Vec<String>, entry: String) {
    if let Some(pos) = lines.iter().position(|l| l.trim() == TARGET_SECTION) {
        lines.insert(pos + 1, entry);
    } else {
        lines.push(entry);
    }
}

/// 确保键为指定值：存在则修改，不存在则插入到目标节之后（或末尾）。
fn ensure_key(lines: &mut Vec<String>, key: &str, value: &str) {
    if set_key(lines, key, value) {
        return;
    }
    insert_in_section(lines, format!("{key}={value}"));
}

/// 同 [`ensure_key`]，但新增键优先插入到 `anchor` 键所在行之后；无锚点则回落到目标节。
fn ensure_key_after(lines: &mut Vec<String>, key: &str, value: &str, anchor: &str) {
    if set_key(lines, key, value) {
        return;
    }
    let entry = format!("{key}={value}");
    if let Some(pos) = lines.iter().position(|l| is_key_line(l, anchor)) {
        lines.insert(pos + 1, entry);
    } else {
        insert_in_section(lines, entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "[/Script/Engine.GameUserSettings]\r\nbShouldLetterbox=True\r\nbLastConfirmedShouldLetterbox=True\r\nResolutionSizeX=1920\r\nResolutionSizeY=1080\r\nLastUserConfirmedResolutionSizeX=1920\r\nLastUserConfirmedResolutionSizeY=1080\r\nLastConfirmedFullscreenMode=0\r\nPreferredFullscreenMode=0\r\nHDRDisplayOutputNits=1000\r\n";

    fn get(content: &str, key: &str) -> Option<String> {
        content
            .lines()
            .find(|l| is_key_line(l, key))
            .map(|l| l.split('=').nth(1).unwrap_or("").to_string())
    }

    #[test]
    fn sets_resolution_values() {
        let out = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        assert_eq!(get(&out, "ResolutionSizeX").as_deref(), Some("2560"));
        assert_eq!(get(&out, "ResolutionSizeY").as_deref(), Some("1440"));
        assert_eq!(
            get(&out, "LastUserConfirmedResolutionSizeX").as_deref(),
            Some("2560")
        );
        assert_eq!(
            get(&out, "LastUserConfirmedResolutionSizeY").as_deref(),
            Some("1440")
        );
        assert_eq!(get(&out, "WindowPosX").as_deref(), Some("0"));
        assert_eq!(get(&out, "WindowPosY").as_deref(), Some("0"));
    }

    #[test]
    fn disables_letterbox_and_sets_modes() {
        let out = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        assert_eq!(get(&out, "bShouldLetterbox").as_deref(), Some("False"));
        assert_eq!(
            get(&out, "bLastConfirmedShouldLetterbox").as_deref(),
            Some("False")
        );
        assert_eq!(get(&out, "bUseDynamicResolution").as_deref(), Some("False"));
        assert_eq!(
            get(&out, "LastConfirmedFullscreenMode").as_deref(),
            Some("2")
        );
        assert_eq!(get(&out, "PreferredFullscreenMode").as_deref(), Some("2"));
    }

    #[test]
    fn inserts_fullscreenmode_after_hdr() {
        let out = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        let lines: Vec<&str> = out.lines().collect();
        let hdr = lines
            .iter()
            .position(|l| l.starts_with("HDRDisplayOutputNits"))
            .unwrap();
        assert_eq!(lines[hdr + 1], "FullscreenMode=2");
        // 仅插入一次
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.trim() == "FullscreenMode=2")
                .count(),
            1
        );
    }

    #[test]
    fn preserves_crlf() {
        let out = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        assert!(out.contains("\r\n"));
    }

    #[test]
    fn idempotent() {
        let once = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        let twice = apply_stretched(&once, &ResolutionConfig::new(2560, 1440));
        assert_eq!(once, twice);
    }

    #[test]
    fn does_not_confuse_similar_keys() {
        // FullscreenMode 不应误改 LastConfirmedFullscreenMode / PreferredFullscreenMode
        let out = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        assert_eq!(
            get(&out, "LastConfirmedFullscreenMode").as_deref(),
            Some("2")
        );
        assert_eq!(get(&out, "PreferredFullscreenMode").as_deref(), Some("2"));
        assert_eq!(get(&out, "FullscreenMode").as_deref(), Some("2"));
    }

    #[test]
    fn existing_fullscreenmode_is_updated_not_duplicated() {
        let input =
            "[/Script/Engine.GameUserSettings]\nHDRDisplayOutputNits=1000\nFullscreenMode=0\n";
        let out = apply_stretched(input, &ResolutionConfig::new(2560, 1440));
        // 精确按行统计，避免把 LastConfirmed/Preferred FullscreenMode 算进来
        assert_eq!(
            out.lines()
                .filter(|l| l.trim() == "FullscreenMode=2")
                .count(),
            1
        );
        assert_eq!(get(&out, "FullscreenMode").as_deref(), Some("2"));
    }

    #[test]
    fn backup_path_appends_suffix() {
        let p = Path::new("/a/b/GameUserSettings.ini");
        assert_eq!(
            backup_path(p),
            Path::new("/a/b/GameUserSettings.ini.valbak")
        );
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("vsg_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn make_test_file_writable(path: &Path) {
        let mut permissions = fs::metadata(path).unwrap().permissions();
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
        fs::set_permissions(path, permissions).unwrap();
    }

    const CN_SEARCH_PERF_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

    struct FakeInstallTree {
        root: PathBuf,
    }

    impl FakeInstallTree {
        fn new(tag: &str) -> Self {
            let root = temp_dir(tag);
            fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn cn_live_root(&self, prefix: &[&str]) -> PathBuf {
            let mut publisher = self.root.clone();
            for segment in prefix {
                publisher.push(segment);
            }
            publisher.push(CN_PUBLISHER_DIR);

            let live = join_path(&publisher, CN_LIVE_SUBPATH);
            fs::create_dir_all(&live).unwrap();
            live
        }

        fn wegame_cn_live_root(&self, prefix: &[&str]) -> PathBuf {
            let mut apps = self.root.clone();
            for segment in prefix {
                apps.push(segment);
            }

            let live = join_path(
                &apps.join("WeGameApps"),
                &["rail_apps", "无畏契约(2001715)", "live"],
            );
            fs::create_dir_all(&live).unwrap();
            live
        }
    }

    impl Drop for FakeInstallTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn assert_fake_cn_install_is_found(tag: &str, prefix: &[&str]) {
        let tree = FakeInstallTree::new(tag);
        let expected = tree.cn_live_root(prefix);
        let started = std::time::Instant::now();
        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));
        let elapsed = started.elapsed();

        eprintln!("{tag}: depth={}, elapsed={elapsed:?}", prefix.len() + 1);
        assert_eq!(found, Some(expected));
        assert!(
            elapsed < CN_SEARCH_PERF_BUDGET,
            "{tag} 查询耗时 {elapsed:?}，超过预算 {CN_SEARCH_PERF_BUDGET:?}"
        );
    }

    #[test]
    fn discovers_cn_live_root_directly_below_scan_root() {
        assert_fake_cn_install_is_found("cn_direct_install", &[]);
    }

    #[test]
    fn discovers_cn_live_root_below_nested_unicode_directories() {
        assert_fake_cn_install_is_found("cn_nested_unicode_install", &["素材", "ACLOS"]);
    }

    #[test]
    fn discovers_wegame_cn_live_root() {
        let tree = FakeInstallTree::new("cn_wegame_install");
        let expected = tree.wegame_cn_live_root(&["Tencent Games", "1"]);

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, Some(expected));
    }

    #[test]
    fn discovers_english_named_wegame_app_id_live_root() {
        let tree = FakeInstallTree::new("cn_wegame_english_app_id_install");
        let expected = join_path(
            &tree.root.join(CN_WEGAME_APPS_DIR),
            &["rail_apps", "VALORANT(2001715)", "live"],
        );
        fs::create_dir_all(&expected).unwrap();

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, Some(expected));
    }

    #[test]
    fn discovers_wegame_rail_apps_valorant_live_root() {
        let tree = FakeInstallTree::new("cn_wegame_rail_apps_valorant_install");
        let expected = join_path(
            &tree.root.join(CN_WEGAME_APPS_DIR),
            &["rail_apps", "VALORANT", "live"],
        );
        fs::create_dir_all(&expected).unwrap();

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, Some(expected));
    }

    #[test]
    fn discovers_cafe_layout_cn_named_live_root_under_any_parent() {
        // 网吧管理系统把游戏目录重排到自有分类目录下（如 D:\网络游戏\无畏契约\live）。
        let tree = FakeInstallTree::new("cn_cafe_layout_install");
        let expected = tree.root.join("网络游戏").join("无畏契约").join("live");
        fs::create_dir_all(&expected).unwrap();

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, Some(expected));
    }

    #[test]
    fn discovers_app_id_live_root_without_wegame_parents() {
        let tree = FakeInstallTree::new("cn_app_id_any_parent_install");
        let expected = tree
            .root
            .join("DownloadCache")
            .join("无畏契约(2001715)")
            .join("live");
        fs::create_dir_all(&expected).unwrap();

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, Some(expected));
    }

    #[test]
    fn discovers_english_app_id_live_root_without_wegame_parents() {
        let tree = FakeInstallTree::new("cn_english_app_id_any_parent_install");
        let expected = tree
            .root
            .join("Games")
            .join("VALORANT(2001715)")
            .join("live");
        fs::create_dir_all(&expected).unwrap();

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, Some(expected));
    }

    #[test]
    fn ignores_suffixless_valorant_live_root_without_publisher_parent() {
        // 不带应用 ID 的 `VALORANT\live` 与国际服官方布局歧义，
        // 没有 Tencent Games / WeGameApps 父链时不得当作国服安装。
        let tree = FakeInstallTree::new("cn_suffixless_valorant_ambiguous");
        let live = tree.root.join("Games").join("VALORANT").join("live");
        fs::create_dir_all(live).unwrap();

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, None);
    }

    #[test]
    fn ignores_unrecognized_wegame_rail_app() {
        let tree = FakeInstallTree::new("cn_other_wegame_rail_app");
        let live = join_path(
            &tree.root.join(CN_WEGAME_APPS_DIR),
            &["rail_apps", "其他游戏(9999999)", "live"],
        );
        fs::create_dir_all(live).unwrap();

        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));

        assert_eq!(found, None);
    }

    #[test]
    fn discovers_cn_live_root_at_maximum_search_depth() {
        assert_fake_cn_install_is_found(
            "cn_max_depth_install",
            &["游戏收藏", "射击游戏", "国服", "客户端"],
        );
    }

    #[test]
    fn ignores_cn_live_root_beyond_maximum_search_depth() {
        let tree = FakeInstallTree::new("cn_beyond_max_depth");
        tree.cn_live_root(&["一", "二", "三", "四", "五"]);
        let started = std::time::Instant::now();
        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));
        let elapsed = started.elapsed();

        eprintln!("cn_beyond_max_depth: elapsed={elapsed:?}");
        assert_eq!(found, None);
        assert!(
            elapsed < CN_SEARCH_PERF_BUDGET,
            "超深目录查询耗时 {elapsed:?}，超过预算 {CN_SEARCH_PERF_BUDGET:?}"
        );
    }

    #[test]
    fn cn_install_search_performance_with_wide_nested_decoy_tree() {
        const BRANCHES: usize = 32;
        const LEAVES_PER_BRANCH: usize = 12;
        const DECOY_DIRECTORIES: usize = BRANCHES + BRANCHES * LEAVES_PER_BRANCH * 5;

        let tree = FakeInstallTree::new("cn_search_performance");
        for branch in 0..BRANCHES {
            for leaf in 0..LEAVES_PER_BRANCH {
                let decoy = tree
                    .root
                    .join(format!("library_{branch:02}"))
                    .join(format!("shelf_{leaf:02}"))
                    .join("archive")
                    .join(CN_PUBLISHER_DIR)
                    .join("VALORANT Preview")
                    .join("live");
                fs::create_dir_all(decoy).unwrap();
            }
        }

        let started = std::time::Instant::now();
        let missing = find_cn_install_root_in(std::slice::from_ref(&tree.root));
        let miss_elapsed = started.elapsed();
        assert_eq!(missing, None);

        let expected = tree.cn_live_root(&["zz_target", "素材", "ACLOS", "current"]);
        let started = std::time::Instant::now();
        let found = find_cn_install_root_in(std::slice::from_ref(&tree.root));
        let hit_elapsed = started.elapsed();

        eprintln!(
            "cn_search_performance: decoy_directories={DECOY_DIRECTORIES}, miss={miss_elapsed:?}, max_depth_hit={hit_elapsed:?}"
        );
        assert_eq!(found, Some(expected));
        assert!(
            miss_elapsed < CN_SEARCH_PERF_BUDGET,
            "未命中查询耗时 {miss_elapsed:?}，超过预算 {CN_SEARCH_PERF_BUDGET:?}"
        );
        assert!(
            hit_elapsed < CN_SEARCH_PERF_BUDGET,
            "命中查询耗时 {hit_elapsed:?}，超过预算 {CN_SEARCH_PERF_BUDGET:?}"
        );
    }

    /// 国际服：在 UE4 标准顶层位置 `WindowsClient/GameUserSettings.ini` 写入占位 ini。
    fn write_top_level_ini(config_root: &Path) -> PathBuf {
        let ini_dir = config_root.join("WindowsClient");
        fs::create_dir_all(&ini_dir).unwrap();
        let ini = ini_dir.join("GameUserSettings.ini");
        fs::write(&ini, "x").unwrap();
        ini
    }

    /// 国服：在账户快照目录 `<uuid>/WindowsClient/GameUserSettings.ini` 写入占位 ini。
    fn write_snapshot_ini(config_root: &Path, uuid: &str) -> PathBuf {
        let ini_dir = config_root.join(uuid).join("WindowsClient");
        fs::create_dir_all(&ini_dir).unwrap();
        let ini = ini_dir.join("GameUserSettings.ini");
        fs::write(&ini, "x").unwrap();
        ini
    }

    /// 在 `<config_root>/WindowsClient/RiotLocalMachine.ini` 写入指向 `uuid` 的 LastKnownUser。
    fn write_last_known_user(config_root: &Path, uuid: &str) {
        let dir = config_root.join("WindowsClient");
        fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("RiotLocalMachine.ini");
        fs::write(&ini, format!("[UserInfo]\nLastKnownUser={uuid}")).unwrap();
    }

    #[test]
    fn intl_locates_top_level_ini_from_valorant_root() {
        // 国际服：UE4 标准顶层位置生效。
        let base = temp_dir("intl_root");
        let cfg = config_dir(&base);
        let ini = write_top_level_ini(&cfg);

        assert_eq!(find_ini_files(&base, GameRegion::Intl), vec![ini]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn intl_locates_top_level_ini_from_local_data_root() {
        let base = temp_dir("intl_local");
        let config_root = base.join("Saved").join("Config");
        let ini = write_top_level_ini(&config_root);

        assert_eq!(find_ini_files(&base, GameRegion::Intl), vec![ini]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn intl_ignores_account_snapshot_dirs() {
        // 国际服只认顶层；uuid 账户快照目录即便存在也不返回。
        let base = temp_dir("intl_ignore_snapshot");
        let cfg = config_dir(&base);
        let ini = write_top_level_ini(&cfg);
        let snapshot = cfg
            .join("0609fd24-2dad-5c63-8da5-22c4854ef1f8-alpha1")
            .join("WindowsClient");
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(snapshot.join("GameUserSettings.ini"), "y").unwrap();

        assert_eq!(find_ini_files(&base, GameRegion::Intl), vec![ini]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cn_locates_account_snapshot_ini() {
        // 国服：LastKnownUser 匹配的账户快照目录生效（前缀覆盖 -alpha1 等后缀）。
        let base = temp_dir("cn_snapshot");
        let cfg = config_dir(&base);
        let ini = write_snapshot_ini(&cfg, "0609fd24-2dad-5c63-8da5-22c4854ef1f8-alpha1");
        write_last_known_user(&cfg, "0609fd24-2dad-5c63-8da5-22c4854ef1f8");

        assert_eq!(find_ini_files(&base, GameRegion::Cn), vec![ini]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cn_only_last_known_user_returned() {
        // 国服多账户：仅返回 LastKnownUser 指定的那一个，其余账户快照被忽略。
        let base = temp_dir("cn_multi");
        let cfg = config_dir(&base);
        let ini_a = write_snapshot_ini(&cfg, "uuid-a");
        let _ini_b = write_snapshot_ini(&cfg, "uuid-b");
        write_last_known_user(&cfg, "uuid-a");

        assert_eq!(find_ini_files(&base, GameRegion::Cn), vec![ini_a]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cn_no_riot_local_machine_returns_empty() {
        // 国服缺 RiotLocalMachine.ini → 不知活跃账户，返回空（不退回"全部"）。
        let base = temp_dir("cn_no_lku");
        let cfg = config_dir(&base);
        write_snapshot_ini(&cfg, "uuid-a");
        write_snapshot_ini(&cfg, "uuid-b");

        assert!(find_ini_files(&base, GameRegion::Cn).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cn_ignores_top_level_ini() {
        // 国服不读顶层：即便存在顶层 ini，也只返回账户快照。
        let base = temp_dir("cn_ignore_top");
        let cfg = config_dir(&base);
        write_top_level_ini(&cfg);
        let ini = write_snapshot_ini(&cfg, "uuid-cn");
        write_last_known_user(&cfg, "uuid-cn");

        assert_eq!(find_ini_files(&base, GameRegion::Cn), vec![ini]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_path_returns_empty() {
        let base = temp_dir("missing");
        assert!(find_ini_files(&base, GameRegion::Cn).is_empty());
        assert!(find_ini_files(&base, GameRegion::Intl).is_empty());
    }

    const MONITOR_AUTO_SAMPLE_LF: &str = "[/Script/ShooterGame.ShooterGameUserSettings]\nbShouldLetterbox=True\nbLastConfirmedShouldLetterbox=True\nResolutionSizeX=1920\nPreferredFullscreenMode=2\nLastConfirmedFullscreenMode=2\nFullscreenMode=0\n[ScalabilityGroups]\nbShouldLetterbox=DoNotTouch\n";

    #[test]
    fn monitor_auto_repair_changes_only_gate_fields() {
        let out = repair_monitor_auto_content(MONITOR_AUTO_SAMPLE_LF).unwrap();

        assert!(out.contains("bShouldLetterbox=False\n"));
        assert!(out.contains("bLastConfirmedShouldLetterbox=False\n"));
        assert!(out.contains("FullscreenMode=1\n"));
        assert!(out.contains("ResolutionSizeX=1920\n"));
        assert!(out.contains("PreferredFullscreenMode=2\n"));
        assert!(out.contains("LastConfirmedFullscreenMode=2\n"));
        assert!(out.contains("[ScalabilityGroups]\nbShouldLetterbox=DoNotTouch\n"));
    }

    #[test]
    fn monitor_auto_targets_preserve_other_shooter_settings() {
        let input = "[/Script/ShooterGame.ShooterGameUserSettings]\n\
bShouldLetterbox=False\n\
bLastConfirmedShouldLetterbox=False\n\
FullscreenMode=1\n\
LastConfirmedFullscreenMode=2\n\
PreferredFullscreenMode=2\n\
ResolutionSizeX=1920\n\
[/Script/Other.Section]\n\
FullscreenMode=9\n";

        let out = repair_monitor_auto_content_with_targets(input, 0, false).unwrap();
        assert!(out.contains("bShouldLetterbox=True\n"));
        assert!(out.contains("bLastConfirmedShouldLetterbox=True\n"));
        assert!(out.contains("FullscreenMode=0\n"));
        assert!(out.contains("LastConfirmedFullscreenMode=2\n"));
        assert!(out.contains("PreferredFullscreenMode=2\n"));
        assert!(out.contains("ResolutionSizeX=1920\n"));
        assert!(out.contains("[/Script/Other.Section]\nFullscreenMode=9\n"));
        assert!(monitor_auto_content_issues_with_targets(&out, 0, false).is_empty());
        assert_eq!(
            repair_monitor_auto_content_with_targets(&out, 0, false).unwrap(),
            out
        );
    }

    #[test]
    fn monitor_auto_repair_inserts_all_required_gate_fields() {
        let input = "[/Script/ShooterGame.ShooterGameUserSettings]\r\nResolutionSizeX=2560\r\n";
        let out = repair_monitor_auto_content(input).unwrap();

        assert!(out.contains("bShouldLetterbox=False\r\n"));
        assert!(out.contains("bLastConfirmedShouldLetterbox=False\r\n"));
        assert!(out.contains("FullscreenMode=1\r\n"));
        assert!(!out.replace("\r\n", "").contains('\n'));
        assert!(monitor_auto_content_issues(&out).is_empty());
    }

    #[test]
    fn monitor_auto_repair_ignores_comments_and_similar_keys() {
        let input = "[/Script/ShooterGame.ShooterGameUserSettings]\n;bShouldLetterbox=True\n# FullscreenMode=0\nLastConfirmedFullscreenMode=2\nPreferredFullscreenMode=2\n";
        let out = repair_monitor_auto_content(input).unwrap();

        assert!(out.contains(";bShouldLetterbox=True"));
        assert!(out.contains("# FullscreenMode=0"));
        assert!(out.contains("LastConfirmedFullscreenMode=2"));
        assert!(out.contains("PreferredFullscreenMode=2"));
        assert_eq!(
            out.lines()
                .filter(|line| *line == "FullscreenMode=1")
                .count(),
            1
        );
    }

    #[test]
    fn monitor_auto_repair_is_idempotent_and_requires_target_section() {
        let once = repair_monitor_auto_content(MONITOR_AUTO_SAMPLE_LF).unwrap();
        let twice = repair_monitor_auto_content(&once).unwrap();
        assert_eq!(once, twice);
        let error = repair_monitor_auto_content("[Other]\nx=1\n").unwrap_err();
        let detail = format!("{error:#}");
        assert!(detail.contains("缺少目标配置节 [/Script/ShooterGame.ShooterGameUserSettings]"));
        assert!(detail.contains("不要手工添加该配置节"));
        assert!(detail.contains("完全退出 VALORANT 和 Riot Client"));
        assert!(detail.contains("重命名为 GameUserSettings.ini.broken"));
        assert!(detail.contains("启动一次对应区服 VALORANT"));
        assert!(detail.contains("进入主界面并保存任意一项游戏设置"));
        assert!(detail.contains("正常退出游戏"));
        assert!(detail.contains("重新开启自动模式"));
        assert_eq!(
            monitor_auto_content_issues("[Other]\nx=1\n"),
            vec![MonitorAutoContentIssue::MissingTargetSection]
        );
    }

    #[test]
    fn monitor_auto_compliance_requires_fullscreen_mode() {
        let compliant = "[/Script/ShooterGame.ShooterGameUserSettings]\nbShouldLetterbox=False\nbLastConfirmedShouldLetterbox=False\n";
        assert_eq!(
            monitor_auto_content_issues(compliant),
            vec![MonitorAutoContentIssue::MissingKey {
                key: "FullscreenMode"
            }]
        );

        let issues = monitor_auto_content_issues(&format!("{compliant}FullscreenMode=2\n"));
        assert_eq!(
            issues,
            vec![MonitorAutoContentIssue::UnexpectedValue {
                key: "FullscreenMode",
                actual: "2".to_string(),
                expected: "1",
            }]
        );
    }

    #[test]
    fn monitor_auto_gate_uses_shooter_section_and_cleans_legacy_engine_writes() {
        let input = "[/Script/ShooterGame.ShooterGameUserSettings]\nbShouldLetterbox=True\nbLastConfirmedShouldLetterbox=True\nResolutionSizeX=1440\n[/Script/Engine.GameUserSettings]\nFullscreenMode=1\nbShouldLetterbox=False\nbLastConfirmedShouldLetterbox=False\nHDRDisplayOutputNits=1000\n[ScalabilityGroups]\nsg.TextureQuality=0\n";

        assert_eq!(
            monitor_auto_content_issues(input),
            vec![
                MonitorAutoContentIssue::UnexpectedValue {
                    key: "bShouldLetterbox",
                    actual: "True".to_string(),
                    expected: "False",
                },
                MonitorAutoContentIssue::UnexpectedValue {
                    key: "bLastConfirmedShouldLetterbox",
                    actual: "True".to_string(),
                    expected: "False",
                },
                MonitorAutoContentIssue::MissingKey {
                    key: "FullscreenMode",
                },
            ]
        );

        let out = repair_monitor_auto_content(input).unwrap();
        assert!(monitor_auto_content_issues(&out).is_empty());
        let engine_section = out
            .split("[/Script/Engine.GameUserSettings]\n")
            .nth(1)
            .unwrap()
            .split("[ScalabilityGroups]\n")
            .next()
            .unwrap();
        assert!(!engine_section.lines().any(|line| {
            is_key_line(line, "bShouldLetterbox")
                || is_key_line(line, "bLastConfirmedShouldLetterbox")
                || is_key_line(line, "FullscreenMode")
        }));
        assert!(engine_section.contains("HDRDisplayOutputNits=1000"));
    }

    #[test]
    fn monitor_auto_inspection_reports_unreadable_effective_config() {
        let base = temp_dir("monitor_auto_read_failed");
        let cfg = config_dir(&base);
        let ini = write_top_level_ini(&cfg);
        fs::write(&ini, [0xff, 0xfe, 0xfd]).unwrap();

        let report = inspect_monitor_auto_config(&base, GameRegion::Intl);

        assert_eq!(report.status, MonitorAutoConfigStatus::ReadFailed);
        assert_eq!(report.files, vec![ini]);
        assert_eq!(report.diagnostics.len(), 1);
        assert!(report.diagnostics[0].contains("读取"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_file_repair_does_not_create_valbak() {
        let base = temp_dir("monitor_auto_no_backup");
        let cfg = config_dir(&base);
        let ini = write_top_level_ini(&cfg);
        fs::write(&ini, MONITOR_AUTO_SAMPLE_LF).unwrap();

        let report = repair_monitor_auto_config_files(&base, GameRegion::Intl).unwrap();

        assert!(report.is_compliant());
        assert!(!backup_path(&ini).exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_read_only_config_reports_actionable_reason_without_changes() {
        let base = temp_dir("monitor_auto_read_only");
        let cfg = config_dir(&base);
        let ini = write_top_level_ini(&cfg);
        fs::write(&ini, MONITOR_AUTO_SAMPLE_LF).unwrap();
        let mut permissions = fs::metadata(&ini).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&ini, permissions).unwrap();

        let error = repair_monitor_auto_config_files(&base, GameRegion::Intl).unwrap_err();
        let detail = format!("{error:#}");
        let user_message = format_config_error_for_user(&error)
            .expect("read-only config errors must have a dedicated user-facing message");

        assert!(detail.contains("配置文件为只读，无法修改"));
        assert!(detail.contains("取消“只读”属性后重试"));
        assert!(detail.contains(&ini.display().to_string()));
        assert!(user_message.starts_with("需要处理：\n- 配置文件："));
        assert!(user_message.contains("\n原因：配置文件带有“只读”属性。"));
        assert!(user_message.contains("\n处理步骤："));
        assert!(user_message.contains("\n技术详情："));
        assert!(user_message.contains(&ini.display().to_string()));
        assert_eq!(fs::read_to_string(&ini).unwrap(), MONITOR_AUTO_SAMPLE_LF);
        assert!(fs::metadata(&ini).unwrap().permissions().readonly());

        make_test_file_writable(&ini);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn manual_apply_read_only_config_uses_the_same_structured_message() {
        let base = temp_dir("manual_apply_read_only");
        fs::create_dir_all(&base).unwrap();
        let ini = base.join("GameUserSettings.ini");
        fs::write(&ini, "[/Script/Engine.GameUserSettings]\n").unwrap();
        let mut permissions = fs::metadata(&ini).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&ini, permissions).unwrap();

        let error = apply_with_backup(&ini, &ResolutionConfig::new(1440, 1080)).unwrap_err();
        let user_message = format_config_error_for_user(&error)
            .expect("manual and automatic config writes must share access guidance");

        assert!(user_message.starts_with("需要处理：\n- 配置文件："));
        assert!(user_message.contains("原因：配置文件带有“只读”属性。"));
        assert!(user_message.contains("完全退出 VALORANT 和 Riot Client"));
        assert!(user_message.contains(&ini.display().to_string()));
        assert!(!backup_path(&ini).exists());

        make_test_file_writable(&ini);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restoring_a_read_only_config_uses_the_same_structured_message() {
        let base = temp_dir("restore_read_only");
        fs::create_dir_all(&base).unwrap();
        let ini = base.join("GameUserSettings.ini");
        fs::write(&ini, "current").unwrap();
        fs::write(backup_path(&ini), "original").unwrap();
        let mut permissions = fs::metadata(&ini).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&ini, permissions).unwrap();

        let error = restore_backup(&ini).unwrap_err();
        let user_message = format_config_error_for_user(&error)
            .expect("config restore failures must share the access guidance");

        assert!(user_message.contains(&format!("- 配置文件：{}", ini.display())));
        assert!(user_message.contains("原因：配置文件带有“只读”属性。"));
        assert!(user_message.contains("处理步骤："));
        assert_eq!(fs::read_to_string(&ini).unwrap(), "current");

        make_test_file_writable(&ini);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn permission_denied_while_writing_names_the_file_and_separates_the_reason() {
        let base = temp_dir("monitor_auto_permission_denied");
        fs::create_dir_all(&base).unwrap();
        let ini = base.join("GameUserSettings.ini");
        fs::write(&ini, MONITOR_AUTO_SAMPLE_LF).unwrap();

        let error =
            repair_monitor_auto_files_with(std::slice::from_ref(&ini), |_path, _content| {
                Err(
                    io::Error::new(io::ErrorKind::PermissionDenied, "injected access denied")
                        .into(),
                )
            })
            .unwrap_err();
        let user_message = format_config_error_for_user(&error)
            .expect("permission-denied config writes must have dedicated guidance");

        assert!(user_message.contains(&format!("- 配置文件：{}", ini.display())));
        assert!(user_message.contains("原因：Windows 拒绝访问该配置文件或所在目录。"));
        assert!(user_message.contains("当前 Windows 用户的写入权限"));
        assert!(user_message.contains("安全软件或同步软件"));
        assert!(user_message.contains("技术详情："));
        assert!(user_message.contains("injected access denied"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_read_only_config_directory_reports_actionable_reason_without_changes() {
        let base = temp_dir("monitor_auto_read_only_directory");
        let cfg = config_dir(&base);
        let ini = write_top_level_ini(&cfg);
        fs::write(&ini, MONITOR_AUTO_SAMPLE_LF).unwrap();
        let directory = ini.parent().unwrap();
        let mut permissions = fs::metadata(directory).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(directory, permissions).unwrap();

        let error = repair_monitor_auto_config_files(&base, GameRegion::Intl).unwrap_err();
        let detail = format!("{error:#}");
        let user_message = format_config_error_for_user(&error)
            .expect("read-only config directory errors must have a dedicated user-facing message");

        assert!(detail.contains("配置文件所在目录为只读"));
        assert!(detail.contains("无法创建临时文件或替换配置"));
        assert!(detail.contains("取消该目录的“只读”属性后重试"));
        assert!(detail.contains(&directory.display().to_string()));
        assert!(user_message.starts_with("需要处理：\n- 配置文件："));
        assert!(user_message.contains(&format!("\n- 所在目录：{}", directory.display())));
        assert!(user_message.contains("\n原因：配置文件所在目录带有“只读”属性。"));
        assert!(user_message.contains("\n处理步骤："));
        assert!(user_message.contains("\n技术详情："));
        assert_eq!(fs::read_to_string(&ini).unwrap(), MONITOR_AUTO_SAMPLE_LF);
        assert!(!fs::metadata(&ini).unwrap().permissions().readonly());

        make_test_file_writable(directory);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_read_only_config_and_directory_report_both_paths_without_changes() {
        let base = temp_dir("monitor_auto_read_only_file_and_directory");
        let cfg = config_dir(&base);
        let ini = write_top_level_ini(&cfg);
        fs::write(&ini, MONITOR_AUTO_SAMPLE_LF).unwrap();
        let directory = ini.parent().unwrap();

        for path in [&ini, directory] {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }

        let error = repair_monitor_auto_config_files(&base, GameRegion::Intl).unwrap_err();
        let detail = format!("{error:#}");
        let user_message = format_config_error_for_user(&error)
            .expect("combined read-only errors must have a dedicated user-facing message");

        assert!(detail.contains("配置文件和所在目录均为只读"));
        assert!(detail.contains("取消两者的“只读”属性后重试"));
        assert!(detail.contains(&ini.display().to_string()));
        assert!(detail.contains(&directory.display().to_string()));
        assert!(user_message.contains("原因：配置文件和所在目录都带有“只读”属性。"));
        assert!(user_message.contains(&format!("- 配置文件：{}", ini.display())));
        assert!(user_message.contains(&format!("- 所在目录：{}", directory.display())));
        assert_eq!(fs::read_to_string(&ini).unwrap(), MONITOR_AUTO_SAMPLE_LF);

        make_test_file_writable(&ini);
        make_test_file_writable(directory);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_cn_inspection_includes_snapshot_and_top_level_sync_file() {
        let base = temp_dir("monitor_auto_cn_sync_inspection");
        let cfg = config_dir(&base);
        let top_level = write_top_level_ini(&cfg);
        let snapshot = write_snapshot_ini(&cfg, "selected-user-alpha1");
        write_last_known_user(&cfg, "selected-user");
        let compliant = repair_monitor_auto_content(MONITOR_AUTO_SAMPLE_LF).unwrap();
        fs::write(&snapshot, compliant).unwrap();
        fs::write(&top_level, MONITOR_AUTO_SAMPLE_LF).unwrap();

        let report = inspect_monitor_auto_config(&base, GameRegion::Cn);

        let mut expected_files = vec![snapshot, top_level];
        expected_files.sort();
        assert_eq!(report.files, expected_files);
        assert_eq!(report.status, MonitorAutoConfigStatus::NonCompliant);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_cn_top_level_cannot_replace_missing_snapshot() {
        let base = temp_dir("monitor_auto_cn_top_level_only");
        let cfg = config_dir(&base);
        write_top_level_ini(&cfg);

        let report = inspect_monitor_auto_config(&base, GameRegion::Cn);

        assert_eq!(
            report.status,
            MonitorAutoConfigStatus::EffectiveConfigNotFound
        );
        assert!(report.files.is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_cn_repair_updates_snapshot_and_top_level_sync_file() {
        let base = temp_dir("monitor_auto_selected_region");
        let cfg = config_dir(&base);
        let top_level = write_top_level_ini(&cfg);
        let snapshot = write_snapshot_ini(&cfg, "selected-user-alpha1");
        write_last_known_user(&cfg, "selected-user");
        fs::write(&top_level, MONITOR_AUTO_SAMPLE_LF).unwrap();
        fs::write(&snapshot, MONITOR_AUTO_SAMPLE_LF).unwrap();

        let report = repair_monitor_auto_config_files(&base, GameRegion::Cn).unwrap();

        let mut expected_files = vec![snapshot.clone(), top_level.clone()];
        expected_files.sort();
        assert_eq!(report.files, expected_files);
        assert!(monitor_auto_content_issues(&fs::read_to_string(snapshot).unwrap()).is_empty());
        assert!(monitor_auto_content_issues(&fs::read_to_string(top_level).unwrap()).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_multi_file_failure_rolls_back_memory_snapshots() {
        let base = temp_dir("monitor_auto_rollback");
        fs::create_dir_all(&base).unwrap();
        let first = base.join("first.ini");
        let second = base.join("second.ini");
        fs::write(&first, MONITOR_AUTO_SAMPLE_LF).unwrap();
        fs::write(&second, MONITOR_AUTO_SAMPLE_LF).unwrap();
        let paths = vec![first.clone(), second.clone()];

        let error = repair_monitor_auto_files_with(&paths, |path, content| {
            if path == second {
                bail!("injected write failure");
            }
            fs::write(path, content).map_err(Into::into)
        })
        .unwrap_err();

        assert!(error.to_string().contains("此前修改已回滚"));
        assert_eq!(fs::read_to_string(&first).unwrap(), MONITOR_AUTO_SAMPLE_LF);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn monitor_auto_multi_file_failure_reports_rollback_failure() {
        let base = temp_dir("monitor_auto_rollback_failure");
        fs::create_dir_all(&base).unwrap();
        let first = base.join("first.ini");
        let second = base.join("second.ini");
        fs::write(&first, MONITOR_AUTO_SAMPLE_LF).unwrap();
        fs::write(&second, MONITOR_AUTO_SAMPLE_LF).unwrap();
        let paths = vec![first.clone(), second.clone()];

        let error = repair_monitor_auto_files_with(&paths, |path, content| {
            if path == second {
                bail!("injected write failure");
            }
            if path == first && content == MONITOR_AUTO_SAMPLE_LF {
                bail!("injected rollback failure");
            }
            fs::write(path, content).map_err(Into::into)
        })
        .unwrap_err();

        let detail = format!("{error:#}");
        assert!(detail.contains("injected write failure"));
        assert!(detail.contains("injected rollback failure"));
        let _ = fs::remove_dir_all(&base);
    }
}
