//! Windows 当前用户登录启动项。
//!
//! 这里是唯一的自启实现：固定写入 HKCU Run\ValStretch，并在写入后回读验证。不会同时维护
//! 启动文件夹、任务计划或旧的兼容路径，避免多个来源互相覆盖。

use anyhow::{bail, Context, Result};
use std::path::Path;

pub const VALUE_NAME: &str = "ValStretch";
pub const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const STARTUP_APPROVED_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
pub const APP_COMPAT_LAYERS_SUBKEY: &str =
    "Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers";

/// 构造唯一的 Run 命令，供注册和回读校验共用。
pub fn command_for_path(executable: &Path, minimized: bool) -> Result<String> {
    if !executable.is_absolute() {
        bail!(
            "自启动 executable 路径必须是绝对路径: {}",
            executable.display()
        );
    }
    let executable = executable.to_str().with_context(|| {
        format!(
            "自启动 executable 路径不是合法 UTF-8: {}",
            executable.display()
        )
    })?;
    if executable.contains('"') {
        bail!("自启动 executable 路径包含不支持的引号: {executable}");
    }
    Ok(if minimized {
        format!("\"{executable}\" /silent")
    } else {
        format!("\"{executable}\"")
    })
}

#[cfg(windows)]
pub fn synchronize(enabled: bool, minimized: bool) -> Result<()> {
    let executable = std::env::current_exe().context("获取当前 ValStretch executable 路径失败")?;
    if enabled {
        validate_executable_location(&executable)?;
        if has_admin_compatibility_flag(&executable)? {
            bail!(
                "当前 executable 带 RUNASADMIN 兼容性标记，Windows 登录不会启动它。请右键 {}，打开“属性 -> 兼容性”，取消“以管理员身份运行此程序”，然后重新开启开机自启动",
                executable.display()
            );
        }
        let command = command_for_path(&executable, minimized)?;
        write_run_value(&command)?;
        clear_startup_approved_disable_flag()?;
        verify_enabled(&command)?;
        Ok(())
    } else {
        remove_run_value()?;
        clear_startup_approved_disable_flag()?;
        verify_disabled()
    }
}

#[cfg(not(windows))]
pub fn synchronize(_enabled: bool, _minimized: bool) -> Result<()> {
    bail!("开机自启动仅支持 Windows")
}

#[cfg(windows)]
fn validate_executable_location(executable: &Path) -> Result<()> {
    let executable = normalized_windows_path(executable);
    let temp = normalized_windows_path(&std::env::temp_dir());
    if executable == temp || executable.starts_with(&format!("{temp}\\")) {
        bail!(
            "当前 executable 位于临时目录，登录启动路径不会稳定。请先把整个 ValStretch 文件夹解压到固定目录（例如 C:\\Program Files\\ValStretch 或用户文档目录），再重新开启开机自启动"
        );
    }
    Ok(())
}

#[cfg(windows)]
fn normalized_windows_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

#[cfg(windows)]
fn verify_enabled(expected: &str) -> Result<()> {
    let actual = read_run_value()?.context("写入后读取 HKCU Run\\ValStretch 为空")?;
    if actual != expected {
        bail!(
            "HKCU Run\\ValStretch 写入后回读不一致。期望: {expected}；实际: {actual}。请检查安全软件或企业策略是否拦截注册表写入，然后重新开启开机自启动"
        );
    }
    if startup_approved_value_exists()? {
        bail!(
            "Windows 仍保留 ValStretch 的 StartupApproved 启动状态。请在任务管理器“启动应用”中启用 ValStretch，关闭安全软件对启动项的限制后重新开启开机自启动"
        );
    }
    let executable = std::env::current_exe().context("回读自启动状态时无法获取 executable 路径")?;
    if has_admin_compatibility_flag(&executable)? {
        bail!(
            "自启动项已写入，但 executable 仍带 RUNASADMIN 兼容性标记。请取消“以管理员身份运行此程序”后重新开启开机自启动"
        );
    }
    Ok(())
}

#[cfg(windows)]
fn verify_disabled() -> Result<()> {
    if let Some(value) = read_run_value()? {
        bail!(
            "删除 HKCU Run\\ValStretch 后仍能回读到值: {value}。请检查安全软件或企业策略是否阻止注册表删除"
        );
    }
    Ok(())
}

#[cfg(windows)]
fn write_run_value(command: &str) -> Result<()> {
    use std::slice;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
        REG_OPEN_CREATE_OPTIONS, REG_SZ,
    };

    let subkey = wide_null(RUN_SUBKEY);
    let value_name = wide_null(VALUE_NAME);
    let command = wide_null(command);
    let bytes = unsafe { slice::from_raw_parts(command.as_ptr().cast::<u8>(), command.len() * 2) };
    let mut key = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPEN_CREATE_OPTIONS(0),
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()
        .context("打开或创建 HKCU Run 注册表项失败；请检查用户注册表权限和安全软件策略")?;
        let result = RegSetValueExW(key, PCWSTR(value_name.as_ptr()), None, REG_SZ, Some(bytes))
            .ok()
            .context("写入 HKCU Run\\ValStretch 失败；请检查安全软件是否拦截启动项注册表写入");
        let close = RegCloseKey(key)
            .ok()
            .context("关闭 HKCU Run 注册表项失败；请重启 Windows 后重试");
        result?;
        close?;
    }
    Ok(())
}

#[cfg(windows)]
fn read_run_value() -> Result<Option<String>> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
        REG_SZ, REG_VALUE_TYPE,
    };

    let subkey = wide_null(RUN_SUBKEY);
    let value_name = wide_null(VALUE_NAME);
    let mut key = HKEY::default();
    unsafe {
        let open = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut key,
        );
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        open.ok()
            .context("读取 HKCU Run 注册表项失败；请检查用户注册表权限")?;

        let read_result = (|| -> Result<Option<String>> {
            let mut kind = REG_VALUE_TYPE::default();
            let mut size = 0u32;
            let query_size = RegQueryValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            );
            if query_size == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            query_size
                .ok()
                .context("读取 HKCU Run\\ValStretch 长度失败")?;
            if kind != REG_SZ {
                bail!(
                    "HKCU Run\\ValStretch 类型不是 REG_SZ（actual={}）。请删除该异常启动项后，在高级设置中重新开启开机自启动",
                    kind.0
                );
            }
            let mut data = vec![0u8; size as usize];
            RegQueryValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            )
            .ok()
            .context("读取 HKCU Run\\ValStretch 内容失败")?;
            if !size.is_multiple_of(2) {
                bail!("HKCU Run\\ValStretch 不是有效的 UTF-16 字符串");
            }
            let units = data[..size as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|bytes| u16::from_ne_bytes(*bytes))
                .take_while(|unit| *unit != 0)
                .collect::<Vec<_>>();
            Ok(Some(String::from_utf16(&units).context(
                "HKCU Run\\ValStretch 不是有效的 Unicode 字符串",
            )?))
        })();
        let close_result = RegCloseKey(key)
            .ok()
            .context("关闭 HKCU Run 注册表项失败；请重启 Windows 后重试");
        let value = read_result?;
        close_result?;
        Ok(value)
    }
}

#[cfg(windows)]
fn remove_run_value() -> Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    let subkey = wide_null(RUN_SUBKEY);
    let value_name = wide_null(VALUE_NAME);
    let mut key = HKEY::default();
    unsafe {
        let open = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        );
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        open.ok().context("打开 HKCU Run 以删除 ValStretch 失败")?;
        let deleted = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
        let close_result = RegCloseKey(key).ok().context("关闭 HKCU Run 注册表项失败");
        if deleted != ERROR_FILE_NOT_FOUND && deleted != ERROR_SUCCESS {
            deleted
                .ok()
                .context("删除 HKCU Run\\ValStretch 失败；请检查安全软件或企业策略")?;
        }
        close_result?;
    }
    Ok(())
}

#[cfg(windows)]
fn clear_startup_approved_disable_flag() -> Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    let subkey = wide_null(STARTUP_APPROVED_SUBKEY);
    let value_name = wide_null(VALUE_NAME);
    let mut key = HKEY::default();
    unsafe {
        let open = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        );
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        open.ok()
            .context("打开 StartupApproved\\Run 失败；请检查用户注册表权限")?;
        let deleted = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
        let close_result = RegCloseKey(key)
            .ok()
            .context("关闭 StartupApproved\\Run 失败");
        if deleted != ERROR_FILE_NOT_FOUND && deleted != ERROR_SUCCESS {
            deleted.ok().context(
                "清除 ValStretch 的 StartupApproved 状态失败；请在任务管理器中启用启动项",
            )?;
        }
        close_result?;
    }
    Ok(())
}

#[cfg(windows)]
fn startup_approved_value_exists() -> Result<bool> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    };

    let subkey = wide_null(STARTUP_APPROVED_SUBKEY);
    let value_name = wide_null(VALUE_NAME);
    let mut key = HKEY::default();
    unsafe {
        let open = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut key,
        );
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        open.ok().context("读取 StartupApproved\\Run 失败")?;
        let query = RegQueryValueExW(key, PCWSTR(value_name.as_ptr()), None, None, None, None);
        let exists: Result<bool> = if query == ERROR_FILE_NOT_FOUND {
            Ok(false)
        } else if query == ERROR_SUCCESS {
            Ok(true)
        } else {
            query.ok().context("回读 StartupApproved\\Run 状态失败")?;
            Ok(false)
        };
        let close_result = RegCloseKey(key)
            .ok()
            .context("关闭 StartupApproved\\Run 回读句柄失败；请重启 Windows 后重试");
        let exists = exists?;
        close_result?;
        Ok(exists)
    }
}

#[cfg(windows)]
fn has_admin_compatibility_flag(executable: &Path) -> Result<bool> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
        KEY_QUERY_VALUE, REG_SZ, REG_VALUE_TYPE,
    };

    let executable = executable.to_str().with_context(|| {
        format!(
            "检查 RUNASADMIN 时 executable 路径不是合法 UTF-8: {}",
            executable.display()
        )
    })?;
    let subkey = wide_null(APP_COMPAT_LAYERS_SUBKEY);
    let value_name = wide_null(executable);
    for (root_name, root) in [("HKCU", HKEY_CURRENT_USER), ("HKLM", HKEY_LOCAL_MACHINE)] {
        unsafe {
            let mut key = HKEY::default();
            let open = RegOpenKeyExW(
                root,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut key,
            );
            if open == ERROR_FILE_NOT_FOUND {
                continue;
            }
            open.ok().with_context(|| {
                format!(
                    "读取 {root_name}\\{} 失败；请检查注册表权限或企业策略后重新开启开机自启动",
                    APP_COMPAT_LAYERS_SUBKEY
                )
            })?;

            let read_result = (|| -> Result<Option<String>> {
                let mut kind = REG_VALUE_TYPE::default();
                let mut size = 0u32;
                let query_size = RegQueryValueExW(
                    key,
                    PCWSTR(value_name.as_ptr()),
                    None,
                    Some(&mut kind),
                    None,
                    Some(&mut size),
                );
                if query_size == ERROR_FILE_NOT_FOUND {
                    return Ok(None);
                }
                query_size
                    .ok()
                    .with_context(|| format!("读取 {root_name} RUNASADMIN 兼容性值长度失败"))?;
                if kind != REG_SZ {
                    bail!(
                        "{root_name} RUNASADMIN 兼容性值类型不是 REG_SZ（actual={}）；请删除该异常兼容性值或通过程序属性重新设置后重试",
                        kind.0
                    );
                }
                let mut data = vec![0u8; size as usize];
                let mut read_size = size;
                RegQueryValueExW(
                    key,
                    PCWSTR(value_name.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut read_size),
                )
                .ok()
                .with_context(|| format!("读取 {root_name} RUNASADMIN 兼容性值失败"))?;
                if !read_size.is_multiple_of(2) {
                    bail!("{root_name} RUNASADMIN 兼容性值不是有效的 UTF-16 字符串");
                }
                let units = data[..read_size as usize]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|bytes| u16::from_ne_bytes(*bytes))
                    .take_while(|unit| *unit != 0)
                    .collect::<Vec<_>>();
                Ok(Some(String::from_utf16(&units).with_context(|| {
                    format!("{root_name} RUNASADMIN 兼容性值不是有效的 Unicode 字符串")
                })?))
            })();
            let close_result = RegCloseKey(key)
                .ok()
                .with_context(|| format!("关闭 {root_name} AppCompatFlags 注册表项失败"));
            let value = read_result?;
            close_result?;
            if value
                .as_deref()
                .is_some_and(|value| value.to_ascii_uppercase().contains("RUNASADMIN"))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(windows)]
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn command_is_one_quoted_path_with_optional_silent_switch() {
        let path = PathBuf::from(if cfg!(windows) {
            r"C:\ValStretch\valstretch.exe"
        } else {
            "/opt/valstretch/valstretch"
        });
        assert_eq!(
            command_for_path(&path, false).unwrap(),
            format!("\"{}\"", path.display())
        );
        assert_eq!(
            command_for_path(&path, true).unwrap(),
            format!("\"{}\" /silent", path.display())
        );
    }

    #[test]
    fn relative_and_quoted_paths_are_rejected() {
        assert!(command_for_path(Path::new("valstretch.exe"), false).is_err());
        assert!(command_for_path(Path::new(r#"C:\bad\quote".exe"#), false).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn temporary_executables_are_rejected_before_registry_changes() {
        let temporary = std::env::temp_dir()
            .join("ValStretch")
            .join("valstretch.exe");
        assert!(validate_executable_location(&temporary).is_err());
        assert!(validate_executable_location(Path::new(r"C:\ValStretch\valstretch.exe")).is_ok());
    }
}
