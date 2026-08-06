use anyhow::{bail, Context, Result};
use std::path::PathBuf;

/// ValStretch 唯一的用户数据目录名称。
pub const APP_DIRECTORY_NAME: &str = "valstretch";

pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// 返回 `%APPDATA%\valstretch`。
pub fn data_dir() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join(APP_DIRECTORY_NAME))
        .context("无法获取用户配置目录；请确认 Windows 用户配置目录可用后重试")
}

/// 返回应用数据目录中的固定文件路径。
///
/// 文件名只由应用内部常量传入，拒绝目录分隔符可以避免路径责任在调用方之间漂移。
pub fn file(file_name: &str) -> Result<PathBuf> {
    if file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name.contains(['\\', '/'])
    {
        bail!("应用数据文件名无效: {file_name}");
    }
    Ok(data_dir()?.join(file_name))
}

pub fn settings_path() -> Result<PathBuf> {
    file(SETTINGS_FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_file_names_are_resolved_under_one_directory() {
        let settings = settings_path().unwrap();
        let hotkeys = file("driver-mode-hotkeys.json").unwrap();
        assert_eq!(settings.parent(), hotkeys.parent());
        assert_eq!(settings.file_name().unwrap(), SETTINGS_FILE_NAME);
    }

    #[test]
    fn nested_file_names_are_rejected() {
        assert!(file("nested/settings.json").is_err());
        assert!(file("..\\settings.json").is_err());
    }
}
