//! GameUserSettings.ini 的查找、备份、还原与“真实拉伸”改写逻辑。
//!
//! 这一模块是纯逻辑、跨平台的，便于在任何系统上做单元测试。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// VALORANT 用户级配置所在的相对路径片段。
const WINDOWS_CLIENT_SUBPATH: &[&str] = &["WindowsClient", "GameUserSettings.ini"];

/// 这些键所在的节（section），用于在键缺失时补插。
const TARGET_SECTION: &str = "[/Script/Engine.GameUserSettings]";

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

/// 自动配置发现到的国服游戏目录 / 国际服本地配置数据目录。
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

/// 通过 NTFS 主文件表快速发现国服游戏目录，并检查国际服本地配置数据目录。
///
/// Windows 上按 Everything 的思路枚举 NTFS 目录记录，并匹配国服路径后缀：
/// `Tencent Games\VALORANT\live`。国际服配置通常固定在当前用户的
/// `%LOCALAPPDATA%\VALORANT`。
pub fn discover_install_roots() -> DiscoveredInstallRoots {
    DiscoveredInstallRoots {
        cn: discover_cn_install_root(),
        intl: discover_intl_install_root(),
    }
}

#[cfg(windows)]
pub fn discover_cn_install_root() -> Option<PathBuf> {
    use std::collections::HashMap;
    use std::ffi::{c_void, OsString};
    use std::mem::size_of;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetDriveTypeW, GetLogicalDrives, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::Ioctl::{
        FSCTL_ENUM_USN_DATA, MFT_ENUM_DATA_V0, USN_RECORD_COMMON_HEADER, USN_RECORD_V2,
    };
    use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
    use windows::Win32::System::IO::DeviceIoControl;

    #[derive(Debug)]
    struct VolumeHandle(HANDLE);

    impl Drop for VolumeHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    #[derive(Debug, Clone)]
    struct DirectoryRecord {
        parent: u64,
        name_start: usize,
        name_len: usize,
    }

    #[derive(Debug, Default)]
    struct DirectoryTable {
        dirs: HashMap<u64, DirectoryRecord>,
        names: Vec<u16>,
    }

    impl DirectoryTable {
        fn insert(&mut self, reference: u64, parent: u64, name: &[u16]) {
            let name_start = self.names.len();
            self.names.extend_from_slice(name);
            self.dirs.insert(
                reference,
                DirectoryRecord {
                    parent,
                    name_start,
                    name_len: name.len(),
                },
            );
        }

        fn get(&self, reference: u64) -> Option<&DirectoryRecord> {
            self.dirs.get(&reference)
        }

        fn contains_key(&self, reference: u64) -> bool {
            self.dirs.contains_key(&reference)
        }

        fn name<'a>(&'a self, record: &DirectoryRecord) -> &'a [u16] {
            &self.names[record.name_start..record.name_start + record.name_len]
        }

        fn iter(&self) -> impl Iterator<Item = (&u64, &DirectoryRecord)> {
            self.dirs.iter()
        }
    }

    #[derive(Debug, Clone)]
    struct DriveRoot {
        letter: char,
        root: PathBuf,
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn scan_drives() -> Vec<DriveRoot> {
        let mask = unsafe { GetLogicalDrives() };
        let mut drives = Vec::new();

        for idx in 0..26 {
            if mask & (1 << idx) == 0 {
                continue;
            }

            let letter = (b'A' + idx as u8) as char;
            let root = format!("{letter}:\\");
            let root_w = wide_null(&root);
            let drive_type = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
            if drive_type != DRIVE_FIXED && drive_type != DRIVE_REMOVABLE {
                continue;
            }

            drives.push(DriveRoot {
                letter,
                root: PathBuf::from(root),
            });
        }

        drives
    }

    fn open_volume(letter: char) -> windows::core::Result<VolumeHandle> {
        let device_path = format!("\\\\.\\{letter}:");
        let device_path_w = wide_null(&device_path);
        let handle = unsafe {
            CreateFileW(
                PCWSTR(device_path_w.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )?
        };
        Ok(VolumeHandle(handle))
    }

    unsafe fn parse_usn_record_v2(
        record_ptr: *const u8,
        record_len: usize,
        dirs: &mut DirectoryTable,
    ) {
        if record_len < size_of::<USN_RECORD_V2>() {
            return;
        }

        let record = std::ptr::read_unaligned(record_ptr.cast::<USN_RECORD_V2>());
        if record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
            return;
        }

        let name_offset = record.FileNameOffset as usize;
        let name_bytes = record.FileNameLength as usize;
        if name_bytes % 2 != 0 || name_offset + name_bytes > record_len {
            return;
        }

        let name_ptr = record_ptr.add(name_offset).cast::<u16>();
        let name_slice = std::slice::from_raw_parts(name_ptr, name_bytes / 2);
        dirs.insert(
            record.FileReferenceNumber,
            record.ParentFileReferenceNumber,
            name_slice,
        );
    }

    fn parse_usn_records(buffer: &[u8], dirs: &mut DirectoryTable) {
        let mut offset = 0usize;

        while offset + size_of::<USN_RECORD_COMMON_HEADER>() <= buffer.len() {
            let header = unsafe {
                std::ptr::read_unaligned(
                    buffer
                        .as_ptr()
                        .add(offset)
                        .cast::<USN_RECORD_COMMON_HEADER>(),
                )
            };
            let record_len = header.RecordLength as usize;
            if record_len == 0 || offset + record_len > buffer.len() {
                break;
            }

            if header.MajorVersion == 2 {
                unsafe {
                    parse_usn_record_v2(buffer.as_ptr().add(offset), record_len, dirs);
                }
            }

            offset += record_len;
        }
    }

    fn enumerate_ntfs_directories(letter: char) -> windows::core::Result<DirectoryTable> {
        const BUFFER_SIZE: usize = 1024 * 1024;
        const NEXT_REFERENCE_BYTES: usize = size_of::<u64>();

        let volume = open_volume(letter)?;
        let mut dirs = DirectoryTable::default();
        let mut enum_data = MFT_ENUM_DATA_V0 {
            StartFileReferenceNumber: 0,
            LowUsn: 0,
            HighUsn: i64::MAX,
        };
        let mut buffer = vec![0u8; BUFFER_SIZE];

        loop {
            let mut bytes_returned = 0u32;
            let result = unsafe {
                DeviceIoControl(
                    volume.0,
                    FSCTL_ENUM_USN_DATA,
                    Some((&enum_data as *const MFT_ENUM_DATA_V0).cast::<c_void>()),
                    size_of::<MFT_ENUM_DATA_V0>() as u32,
                    Some(buffer.as_mut_ptr().cast::<c_void>()),
                    buffer.len() as u32,
                    Some(&mut bytes_returned as *mut u32),
                    None,
                )
            };

            if result.is_err() || bytes_returned as usize <= NEXT_REFERENCE_BYTES {
                break;
            }

            let current_start = enum_data.StartFileReferenceNumber;
            let next_start = u64::from_ne_bytes(
                buffer[..NEXT_REFERENCE_BYTES]
                    .try_into()
                    .expect("u64 slice length is fixed"),
            );
            let records_len = bytes_returned as usize;
            parse_usn_records(&buffer[NEXT_REFERENCE_BYTES..records_len], &mut dirs);

            if next_start <= current_start {
                break;
            }
            enum_data.StartFileReferenceNumber = next_start;
        }

        Ok(dirs)
    }

    fn ascii_u16_eq_ignore_case(actual: u16, expected: u8) -> bool {
        if actual > u8::MAX as u16 {
            return false;
        }

        (actual as u8).eq_ignore_ascii_case(&expected)
    }

    fn is_name(name: &[u16], expected: &str) -> bool {
        let expected = expected.as_bytes();
        name.len() == expected.len()
            && name
                .iter()
                .zip(expected)
                .all(|(&actual, &expected)| ascii_u16_eq_ignore_case(actual, expected))
    }

    fn is_dot_name(name: &[u16]) -> bool {
        name.len() == 1 && name[0] == b'.' as u16
    }

    fn reconstruct_dir_path(root: &Path, dirs: &DirectoryTable, reference: u64) -> Option<PathBuf> {
        let mut parts = Vec::new();
        let mut current = reference;

        for _ in 0..256 {
            let entry = dirs.get(current)?;
            let name = dirs.name(entry);
            if !name.is_empty() && !is_dot_name(name) {
                parts.push(name);
            }
            if entry.parent == current || !dirs.contains_key(entry.parent) {
                break;
            }
            current = entry.parent;
        }

        parts.reverse();
        let mut path = root.to_path_buf();
        for part in parts {
            path.push(OsString::from_wide(part));
        }
        Some(path)
    }

    fn collect_cn_install_roots(root: &Path, dirs: &DirectoryTable) -> Vec<PathBuf> {
        let mut cn = Vec::new();

        for (reference, entry) in dirs.iter() {
            if !is_name(dirs.name(entry), "live") {
                continue;
            }

            let Some(valorant) = dirs.get(entry.parent) else {
                continue;
            };
            if !is_name(dirs.name(valorant), "VALORANT") {
                continue;
            }

            let Some(publisher) = dirs.get(valorant.parent) else {
                continue;
            };
            if !is_name(dirs.name(publisher), "Tencent Games") {
                continue;
            }

            if let Some(path) = reconstruct_dir_path(root, dirs, *reference) {
                if path.is_dir() {
                    cn.push(path);
                }
            }
        }

        cn.sort();
        cn.dedup();
        cn
    }

    for drive in scan_drives() {
        let Ok(dirs) = enumerate_ntfs_directories(drive.letter) else {
            continue;
        };
        let cn = collect_cn_install_roots(&drive.root, &dirs);
        if let Some(root) = cn.into_iter().next() {
            return Some(root);
        }
    }

    None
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

/// 查找候选 Config 目录下所有 `<uuid>/WindowsClient/GameUserSettings.ini`。
///
/// 目录结构：
/// ```text
/// <Config>/
///   0609fd24-....-alpha1/
///     WindowsClient/
///       GameUserSettings.ini
/// ```
/// 可能存在多个 UUID 子目录，全部返回（稳定排序）。
pub fn find_ini_files(valorant_root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();

    for config_root in config_dirs(valorant_root) {
        found.extend(find_ini_files_in_config_dir(&config_root));
    }

    found.sort();
    found.dedup();
    found
}

fn find_ini_files_in_config_dir(config_root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();

    let Ok(entries) = fs::read_dir(&config_root) else {
        return found;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        let mut ini = dir;
        for seg in WINDOWS_CLIENT_SUBPATH {
            ini.push(seg);
        }
        if ini.is_file() {
            found.push(ini);
        }
    }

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

    fn write_ini(config_root: &Path, uuid: &str) -> PathBuf {
        let ini_dir = config_root.join(uuid).join("WindowsClient");
        fs::create_dir_all(&ini_dir).unwrap();
        let ini = ini_dir.join("GameUserSettings.ini");
        fs::write(&ini, "x").unwrap();
        ini
    }

    #[test]
    fn locates_ini_from_valorant_root() {
        // 用户只给 VALORANT 安装根，自动定位到 live/ShooterGame/Saved/Config。
        let base = temp_dir("root");
        let ini = write_ini(&config_dir(&base), "uuid-1");

        let files = find_ini_files(&base);
        assert_eq!(files, vec![ini]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn locates_ini_from_local_valorant_data_root() {
        // 国际服通常位于 %LOCALAPPDATA%/VALORANT/Saved/Config。
        let base = temp_dir("local_data");
        let config_root = base.join("Saved").join("Config");
        let ini = write_ini(&config_root, "uuid-intl");

        assert_eq!(find_ini_files(&base), vec![ini]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn locates_ini_from_direct_config_dir() {
        let base = temp_dir("direct_config");
        let config_root = base.join("Saved").join("Config");
        let ini = write_ini(&config_root, "uuid-direct");

        assert_eq!(find_ini_files(&config_root), vec![ini]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn finds_all_uuid_dirs() {
        let base = temp_dir("multi");
        for u in ["uuid-a", "uuid-b"] {
            let d = config_dir(&base).join(u).join("WindowsClient");
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("GameUserSettings.ini"), "x").unwrap();
        }
        assert_eq!(find_ini_files(&base).len(), 2);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_path_returns_empty() {
        let base = temp_dir("missing");
        assert!(find_ini_files(&base).is_empty());
    }
}
