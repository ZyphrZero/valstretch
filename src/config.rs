//! GameUserSettings.ini 的查找、备份、还原与“真实拉伸”改写逻辑。
//!
//! 这一模块是纯逻辑、跨平台的，便于在任何系统上做单元测试。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::process::GameRegion;

/// VALORANT 用户级配置所在的相对路径片段。
const WINDOWS_CLIENT_SUBPATH: &[&str] = &["WindowsClient", "GameUserSettings.ini"];

/// Riot 帐户活跃标识文件，相对 Config 目录：`WindowsClient/RiotLocalMachine.ini`。
const RIOT_LOCAL_MACHINE_SUBPATH: &[&str] = &["WindowsClient", "RiotLocalMachine.ini"];

/// 这些键所在的节（section），用于在键缺失时补插。
const TARGET_SECTION: &str = "[/Script/Engine.GameUserSettings]";

/// `RiotLocalMachine.ini` 中 `LastKnownUser` 所在节。
const USER_INFO_SECTION: &str = "[UserInfo]";

/// 目标分辨率配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionConfig {
    pub width: u32,
    pub height: u32,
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
const CN_WEGAME_LIVE_SUBPATH: &[&str] = &["rail_apps", "无畏契约(2001715)", "live"];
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
            let live = if entry_name.eq_ignore_ascii_case(CN_PUBLISHER_DIR) {
                Some(join_path(&path, CN_LIVE_SUBPATH))
            } else if entry_name.eq_ignore_ascii_case(CN_WEGAME_APPS_DIR) {
                Some(join_path(&path, CN_WEGAME_LIVE_SUBPATH))
            } else {
                None
            };
            if let Some(live) = live {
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
pub fn restore_backup(ini: &Path) -> io::Result<bool> {
    let bak = backup_path(ini);
    if !bak.is_file() {
        return Ok(false);
    }
    fs::copy(&bak, ini)?;
    Ok(true)
}

/// 读取文件 -> 改写为拉伸配置 -> 写回。
pub fn apply_to_file(ini: &Path, cfg: &ResolutionConfig) -> io::Result<()> {
    let content = fs::read_to_string(ini)?;
    let new_content = apply_stretched(&content, cfg);
    fs::write(ini, new_content)
}

/// 对单个 ini 先备份（保留最早的原始配置）再改写为拉伸配置。
pub fn apply_with_backup(ini: &Path, cfg: &ResolutionConfig) -> io::Result<()> {
    create_backup(ini)?;
    apply_to_file(ini, cfg)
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
}
