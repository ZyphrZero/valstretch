//! Windows 当前用户登录启动任务。
//!
//! 计划任务使用交互式登录令牌，并根据 ValStretch 当前权限选择运行级别；旧 HKCU Run
//! 项只在迁移时清理，不再作为启动实现。

use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;

pub const VALUE_NAME: &str = "ValStretch";
pub const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const STARTUP_APPROVED_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const TASK_NAME_USER: &str = "ValStretch";
const TASK_NAME_ADMIN: &str = "ValStretch (Admin)";
const TASK_XML_DIR: &str = "tasks";
const TASK_XML_USER: &str = "valstretch-task-user.xml";
const TASK_XML_ADMIN: &str = "valstretch-task-admin.xml";

#[derive(Clone, Copy)]
enum TaskMode {
    User,
    Admin,
}

impl TaskMode {
    const fn name(self) -> &'static str {
        match self {
            Self::User => TASK_NAME_USER,
            Self::Admin => TASK_NAME_ADMIN,
        }
    }

    const fn run_level(self) -> &'static str {
        match self {
            Self::User => "LeastPrivilege",
            Self::Admin => "HighestAvailable",
        }
    }

    const fn xml_file_name(self) -> &'static str {
        match self {
            Self::User => TASK_XML_USER,
            Self::Admin => TASK_XML_ADMIN,
        }
    }
}

fn build_task_xml(
    mode: TaskMode,
    user_id: &str,
    executable: &Path,
    minimized: bool,
) -> Result<String> {
    if !executable.is_absolute() {
        bail!(
            "开机自启动 executable 路径必须是绝对路径: {}",
            executable.display()
        );
    }
    let executable = executable.to_str().with_context(|| {
        format!(
            "开机自启动 executable 路径不是合法 UTF-8: {}",
            executable.display()
        )
    })?;
    let user_id = xml_escape(user_id);
    let executable = xml_escape(executable);
    let arguments = if minimized {
        "<Arguments>/silent</Arguments>"
    } else {
        ""
    };

    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>ValStretch 登录启动</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user_id}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user_id}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>{}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>false</StartWhenAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{executable}</Command>
      {arguments}
    </Exec>
  </Actions>
</Task>
"#,
        mode.run_level()
    ))
}

fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn encode_utf16le_with_bom(content: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + content.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in content.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(windows)]
pub fn synchronize(enabled: bool, minimized: bool) -> Result<()> {
    let executable = std::env::current_exe().context("获取当前 ValStretch executable 路径失败")?;
    if enabled {
        validate_executable_location(&executable)?;
    }
    let elevated = crate::monitor_device::process_is_elevated()
        .context("检查 ValStretch 当前管理员权限失败；请重新启动程序后再设置开机自启动")?;
    let mode = if elevated {
        TaskMode::Admin
    } else {
        TaskMode::User
    };
    let other_mode = if elevated {
        TaskMode::User
    } else {
        TaskMode::Admin
    };

    if enabled {
        if !elevated && task_exists(TaskMode::Admin)? {
            bail!(
                "检测到已有管理员级 ValStretch 登录任务。请以管理员身份启动 ValStretch，再关闭并重新开启开机自启动，以更新该任务"
            );
        }
        create_task(mode, &executable, minimized)?;
        if let Err(error) = remove_task(other_mode) {
            return Err(error)
                .context("切换 ValStretch 登录任务权限级别失败；请以管理员身份重新开启开机自启动");
        }
        remove_legacy_startup_entry()?;
        Ok(())
    } else {
        let mut errors = Vec::new();
        if let Err(error) = remove_task(TaskMode::User) {
            errors.push(format!("删除普通用户登录任务失败: {error:#}"));
        }
        if elevated {
            if let Err(error) = remove_task(TaskMode::Admin) {
                errors.push(format!("删除管理员登录任务失败: {error:#}"));
            }
        } else if task_exists(TaskMode::Admin)? {
            errors.push(
                "管理员级 ValStretch 登录任务仍存在；请以管理员身份启动 ValStretch 后关闭开机自启动".to_string(),
            );
        }
        if let Err(error) = remove_legacy_startup_entry() {
            errors.push(format!("清理旧版 Windows 登录启动项失败: {error:#}"));
        }
        if !errors.is_empty() {
            bail!("{}", errors.join("；"));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn synchronize(_enabled: bool, _minimized: bool) -> Result<()> {
    bail!("开机自启动仅支持 Windows")
}

#[cfg(windows)]
fn remove_legacy_startup_entry() -> Result<()> {
    remove_run_value()?;
    clear_startup_approved_disable_flag()?;
    if let Some(value) = read_run_value()? {
        bail!(
            "删除旧 HKCU Run\\ValStretch 启动项后仍能回读到值: {value}。请检查安全软件或企业策略是否阻止注册表删除，然后重新设置开机自启动"
        );
    }
    Ok(())
}

#[cfg(windows)]
fn current_task_user_id() -> Result<String> {
    let username = std::env::var("USERNAME")
        .context("读取当前 Windows 用户名失败；请在正常用户桌面会话中重新开启开机自启动")?;
    let username = username.trim();
    if username.is_empty() {
        bail!("当前 Windows 用户名为空；请在正常用户桌面会话中重新开启开机自启动");
    }
    let domain = std::env::var("USERDOMAIN")
        .context("读取当前 Windows 用户域失败；请在正常用户桌面会话中重新开启开机自启动")?;
    let domain = domain.trim();
    if domain.is_empty() {
        bail!("当前 Windows 用户域为空；请在正常用户桌面会话中重新开启开机自启动");
    }
    Ok(format!("{domain}\\{username}"))
}

#[cfg(windows)]
fn task_xml_path(mode: TaskMode) -> Result<PathBuf> {
    let dir = crate::app_paths::data_dir()?.join(TASK_XML_DIR);
    std::fs::create_dir_all(&dir).with_context(|| {
        format!(
            "创建 Windows 登录任务定义目录失败: {}。请检查 ValStretch 用户数据目录权限后重试",
            dir.display()
        )
    })?;
    Ok(dir.join(mode.xml_file_name()))
}

#[cfg(windows)]
fn write_task_xml(mode: TaskMode, executable: &Path, minimized: bool) -> Result<PathBuf> {
    let user_id = current_task_user_id()?;
    let xml = build_task_xml(mode, &user_id, executable, minimized)?;
    let path = task_xml_path(mode)?;
    std::fs::write(&path, encode_utf16le_with_bom(&xml)).with_context(|| {
        format!(
            "写入 Windows 登录任务定义失败: {}。请检查 ValStretch 用户数据目录权限和磁盘空间后重试",
            path.display()
        )
    })?;
    Ok(path)
}

#[cfg(windows)]
fn create_task(mode: TaskMode, executable: &Path, minimized: bool) -> Result<()> {
    let xml_path = write_task_xml(mode, executable, minimized)?;
    let output = schtasks_command()?
        .args(["/Create", "/TN", mode.name(), "/XML"])
        .arg(&xml_path)
        .args(["/F"])
        .output()
        .context("启动 System32\\schtasks.exe 创建 ValStretch 登录任务失败；请确认 Windows 任务计划程序服务可用后重试")?;
    if !output.status.success() {
        return Err(schtasks_error(
            "创建",
            mode,
            &output,
            "请确认 Windows 任务计划程序服务已启动，当前用户有创建该登录任务的权限，且安全软件或组织策略未拦截；处理后重新开启开机自启动",
        ));
    }
    if !task_exists(mode)? {
        bail!(
            "schtasks.exe 已报告创建成功，但未能查询到登录任务“{}”。请在任务计划程序中检查同名任务是否被策略删除，然后重新开启开机自启动",
            mode.name()
        );
    }
    Ok(())
}

#[cfg(windows)]
fn task_exists(mode: TaskMode) -> Result<bool> {
    let output = schtasks_command()?
        .args(["/Query", "/TN", mode.name()])
        .output()
        .context("启动 System32\\schtasks.exe 查询 ValStretch 登录任务失败；请确认 Windows 任务计划程序服务可用后重试")?;
    if output.status.success() {
        return Ok(true);
    }
    let message = schtasks_output_message(&output);
    if task_not_found(&message) {
        return Ok(false);
    }
    Err(anyhow!(
        "查询 Windows 登录任务“{}”失败（退出码 {:?}）：{}。请检查任务计划程序服务、当前用户权限或安全软件策略后重试",
        mode.name(),
        output.status.code(),
        message
    ))
}

#[cfg(windows)]
fn remove_task(mode: TaskMode) -> Result<()> {
    if !task_exists(mode)? {
        return Ok(());
    }
    let output = schtasks_command()?
        .args(["/Delete", "/TN", mode.name(), "/F"])
        .output()
        .context("启动 System32\\schtasks.exe 删除 ValStretch 登录任务失败；请确认 Windows 任务计划程序服务可用后重试")?;
    if output.status.success() || !task_exists(mode)? {
        return Ok(());
    }
    Err(schtasks_error(
        "删除",
        mode,
        &output,
        "请以创建该任务时使用的 Windows 用户权限运行 ValStretch，并检查任务计划程序服务、安全软件或组织策略；处理后重新关闭开机自启动",
    ))
}

#[cfg(windows)]
fn schtasks_command() -> Result<Command> {
    use std::os::windows::process::CommandExt;

    let system_root = std::env::var_os("SystemRoot")
        .context("读取 Windows SystemRoot 失败；请检查系统环境后重新设置开机自启动")?;
    let path = PathBuf::from(system_root)
        .join("System32")
        .join("schtasks.exe");
    if !path.is_file() {
        bail!(
            "Windows 任务计划程序命令不存在: {}。请修复 Windows 系统组件后重新设置开机自启动",
            path.display()
        );
    }
    let mut command = Command::new(&path);
    command.creation_flags(0x0800_0000);
    Ok(command)
}

#[cfg(windows)]
fn schtasks_error(
    operation: &str,
    mode: TaskMode,
    output: &std::process::Output,
    recovery: &str,
) -> anyhow::Error {
    anyhow!(
        "{operation} Windows 登录任务“{}”失败（退出码 {:?}）：{}。{recovery}",
        mode.name(),
        output.status.code(),
        schtasks_output_message(output)
    )
}

#[cfg(windows)]
fn schtasks_output_message(output: &std::process::Output) -> String {
    let stdout = decode_console_output(&output.stdout).trim().to_string();
    let stderr = decode_console_output(&output.stderr).trim().to_string();
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => "schtasks.exe 未返回错误详情".to_string(),
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout} | {stderr}"),
    }
}

#[cfg(windows)]
fn decode_console_output(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{
        GetOEMCP, MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
    };

    if bytes.is_empty() {
        return String::new();
    }
    let code_page = unsafe { GetOEMCP() };
    let required =
        unsafe { MultiByteToWideChar(code_page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None) };
    if required <= 0 {
        return format!("<无法按 Windows OEM 代码页 {code_page} 解码 schtasks.exe 输出>");
    }
    let mut wide = vec![0u16; required as usize];
    let written = unsafe {
        MultiByteToWideChar(
            code_page,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut wide),
        )
    };
    if written <= 0 {
        return format!("<无法按 Windows OEM 代码页 {code_page} 解码 schtasks.exe 输出>");
    }
    wide.truncate(written as usize);
    String::from_utf16(&wide)
        .unwrap_or_else(|error| format!("<schtasks.exe 输出不是有效 UTF-16 转换结果: {error}>"))
}

#[cfg(windows)]
fn task_not_found(message: &str) -> bool {
    let message = message.to_lowercase();
    [
        "cannot find the file specified",
        "cannot find the path specified",
        "系统找不到指定的文件",
        "系统找不到指定的路径",
        "找不到指定的文件",
        "找不到指定的路径",
        "系統找不到指定的檔案",
        "找不到指定的檔案",
        "指定されたファイルが見つかりません",
        "指定されたパスが見つかりません",
        "시스템이 지정된 파일을 찾을 수 없습니다",
        "지정된 파일을 찾을 수 없습니다",
        "система не может найти указанный файл",
        "система не может найти указанный путь",
    ]
    .iter()
    .any(|phrase| message.contains(phrase))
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
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn task_xml_uses_interactive_logon_and_keeps_silent_argument_optional() {
        let path = PathBuf::from(if cfg!(windows) {
            r"C:\Val&Stretch\valstretch.exe"
        } else {
            "/tmp/Val&Stretch/valstretch.exe"
        });
        let expected_path = path.to_str().unwrap().replace('&', "&amp;");
        let visible = build_task_xml(TaskMode::User, "DOMAIN\\Player", &path, false).unwrap();
        let minimized = build_task_xml(TaskMode::User, "DOMAIN\\Player", &path, true).unwrap();

        assert!(visible.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(visible.contains("<UserId>DOMAIN\\Player</UserId>"));
        assert!(visible.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(visible.contains(&format!("<Command>{expected_path}</Command>")));
        assert!(!visible.contains("<Arguments>"));
        assert!(minimized.contains("<Arguments>/silent</Arguments>"));
    }

    #[test]
    fn admin_task_requests_highest_available_run_level() {
        let xml = build_task_xml(
            TaskMode::Admin,
            "DOMAIN\\Player",
            Path::new(if cfg!(windows) {
                r"C:\ValStretch\valstretch.exe"
            } else {
                "/opt/valstretch/valstretch"
            }),
            false,
        )
        .unwrap();

        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
    }

    #[test]
    fn task_xml_escapes_user_id_and_rejects_relative_executable_paths() {
        let xml = build_task_xml(
            TaskMode::User,
            "DOMAIN\\R&D",
            Path::new(if cfg!(windows) {
                r"C:\ValStretch\valstretch.exe"
            } else {
                "/opt/valstretch/valstretch"
            }),
            false,
        )
        .unwrap();

        assert!(xml.contains("<UserId>DOMAIN\\R&amp;D</UserId>"));
        assert!(
            build_task_xml(TaskMode::User, "Player", Path::new("valstretch.exe"), false).is_err()
        );
    }

    #[test]
    fn task_xml_is_encoded_as_utf16_little_endian_with_bom() {
        let encoded = encode_utf16le_with_bom("<Task>ValStretch</Task>");

        assert_eq!(&encoded[..2], &[0xFF, 0xFE]);
        assert_eq!(
            String::from_utf16(
                &encoded[2..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
                    .collect::<Vec<_>>()
            )
            .unwrap(),
            "<Task>ValStretch</Task>"
        );
    }

    #[cfg(windows)]
    #[test]
    fn task_query_recognizes_missing_tasks_in_supported_windows_locales() {
        for message in [
            "ERROR: The system cannot find the file specified.",
            "错误: 系统找不到指定的文件。",
            "錯誤: 系統找不到指定的檔案。",
            "エラー: 指定されたファイルが見つかりません。",
            "오류: 지정된 파일을 찾을 수 없습니다.",
            "ОШИБКА: Система не может найти указанный файл.",
        ] {
            assert!(task_not_found(message), "not recognized: {message}");
        }
        assert!(!task_not_found("Access is denied."));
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
