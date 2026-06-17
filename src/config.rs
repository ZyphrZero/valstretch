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

/// VALORANT 安装根目录到用户配置（Config）目录的固定相对路径。
const CONFIG_SUBPATH: &[&str] = &["live", "ShooterGame", "Saved", "Config"];

/// 由 VALORANT 安装根目录拼出其 Config 目录。
///
/// 用户只提供 VALORANT 的绝对安装路径（如 `F:\Riot Games\VALORANT`），
/// 其余 `live\ShooterGame\Saved\Config` 在此固定拼接。
pub fn config_dir(valorant_root: &Path) -> PathBuf {
    let mut p = valorant_root.to_path_buf();
    for seg in CONFIG_SUBPATH {
        p.push(seg);
    }
    p
}

/// 查找 Config 目录下所有 `<uuid>/WindowsClient/GameUserSettings.ini`。
///
/// 目录结构：
/// ```text
/// <VALORANT>/live/ShooterGame/Saved/Config/
///   0609fd24-....-alpha1/
///     WindowsClient/
///       GameUserSettings.ini
/// ```
/// 可能存在多个 UUID 子目录，全部返回（稳定排序）。
pub fn find_ini_files(valorant_root: &Path) -> Vec<PathBuf> {
    let config_root = config_dir(valorant_root);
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
        assert_eq!(get(&out, "LastUserConfirmedResolutionSizeX").as_deref(), Some("2560"));
        assert_eq!(get(&out, "LastUserConfirmedResolutionSizeY").as_deref(), Some("1440"));
        assert_eq!(get(&out, "WindowPosX").as_deref(), Some("0"));
        assert_eq!(get(&out, "WindowPosY").as_deref(), Some("0"));
    }

    #[test]
    fn disables_letterbox_and_sets_modes() {
        let out = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        assert_eq!(get(&out, "bShouldLetterbox").as_deref(), Some("False"));
        assert_eq!(get(&out, "bLastConfirmedShouldLetterbox").as_deref(), Some("False"));
        assert_eq!(get(&out, "bUseDynamicResolution").as_deref(), Some("False"));
        assert_eq!(get(&out, "LastConfirmedFullscreenMode").as_deref(), Some("2"));
        assert_eq!(get(&out, "PreferredFullscreenMode").as_deref(), Some("2"));
    }

    #[test]
    fn inserts_fullscreenmode_after_hdr() {
        let out = apply_stretched(SAMPLE, &ResolutionConfig::new(2560, 1440));
        let lines: Vec<&str> = out.lines().collect();
        let hdr = lines.iter().position(|l| l.starts_with("HDRDisplayOutputNits")).unwrap();
        assert_eq!(lines[hdr + 1], "FullscreenMode=2");
        // 仅插入一次
        assert_eq!(lines.iter().filter(|l| l.trim() == "FullscreenMode=2").count(), 1);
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
        assert_eq!(get(&out, "LastConfirmedFullscreenMode").as_deref(), Some("2"));
        assert_eq!(get(&out, "PreferredFullscreenMode").as_deref(), Some("2"));
        assert_eq!(get(&out, "FullscreenMode").as_deref(), Some("2"));
    }

    #[test]
    fn existing_fullscreenmode_is_updated_not_duplicated() {
        let input = "[/Script/Engine.GameUserSettings]\nHDRDisplayOutputNits=1000\nFullscreenMode=0\n";
        let out = apply_stretched(input, &ResolutionConfig::new(2560, 1440));
        // 精确按行统计，避免把 LastConfirmed/Preferred FullscreenMode 算进来
        assert_eq!(out.lines().filter(|l| l.trim() == "FullscreenMode=2").count(), 1);
        assert_eq!(get(&out, "FullscreenMode").as_deref(), Some("2"));
    }

    #[test]
    fn backup_path_appends_suffix() {
        let p = Path::new("/a/b/GameUserSettings.ini");
        assert_eq!(backup_path(p), Path::new("/a/b/GameUserSettings.ini.valbak"));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("vsg_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn locates_ini_from_valorant_root() {
        // 用户只给 VALORANT 安装根，自动定位到 live/ShooterGame/Saved/Config。
        let base = temp_dir("root");
        let ini_dir = config_dir(&base).join("uuid-1").join("WindowsClient");
        fs::create_dir_all(&ini_dir).unwrap();
        fs::write(ini_dir.join("GameUserSettings.ini"), "x").unwrap();

        let files = find_ini_files(&base);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_name().unwrap(), "GameUserSettings.ini");
        assert!(files[0].to_string_lossy().contains("uuid-1"));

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
