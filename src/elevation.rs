//! Windows UAC 提权与管理员重启入口。
//!
//! ValStretch 默认以当前用户权限运行，仅在需要修改 Monitor devnode 时按需申请提权。
//! 用户必须明确确认后才会通过 `runas` 启动同一 exe；拒绝确认不会伪造操作成功。

use crate::i18n::{self, Language};
use anyhow::{bail, Result};

#[cfg(windows)]
use anyhow::Context;

#[cfg(windows)]
use std::path::Path;

/// 管理员重启后使用的内部参数。
pub const ELEVATED_RESTART_ARG: &str = "--valstretch-elevated-restart";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationPurpose {
    ManualMonitor,
    AutoMonitor,
    PendingMonitorRecovery,
}

impl ElevationPurpose {
    pub fn i18n_key(self) -> &'static str {
        match self {
            Self::ManualMonitor => "elevation.purpose_manual_monitor",
            Self::AutoMonitor => "elevation.purpose_auto_monitor",
            Self::PendingMonitorRecovery => "elevation.purpose_pending_recovery",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaunchOutcome {
    Declined,
    Launched,
}

/// 请求用户确认后以管理员身份重新启动当前 exe。
///
/// 返回 `Launched` 后，调用方必须停止当前事件循环；新实例会在单实例锁释放
/// 后继续启动。返回 `Declined` 时，调用方应取消当前操作并保留准确的权限提示。
///
/// 注意：Windows 下本函数会进入 `MessageBoxW` 模态消息循环并调用阻塞的
/// `ShellExecuteW("runas")`。GUI 事件循环启动后不得在 winit 主线程直接调用，
/// 否则会与 winit 的 `WM_PAINT` 重绘缓冲机制形成死循环并卡死界面；请改由
/// 后台线程调用。
#[cfg(windows)]
pub fn prompt_and_relaunch(
    language: Language,
    purpose: ElevationPurpose,
) -> Result<RelaunchOutcome> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TASKMODAL,
        MB_TOPMOST, MB_YESNO, SW_SHOWNORMAL,
    };

    let purpose_text = i18n::t(language, purpose.i18n_key());
    let message = i18n::tr(language, "elevation.required_message", &[purpose_text]);
    let title = wide_null(&i18n::t(language, "elevation.required_title"));
    let message = wide_null(&message);
    let confirmed = unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO
                | MB_ICONWARNING
                | MB_DEFBUTTON2
                | MB_TASKMODAL
                | MB_SETFOREGROUND
                | MB_TOPMOST,
        ) == IDYES
    };
    if !confirmed {
        return Ok(RelaunchOutcome::Declined);
    }

    let executable = std::env::current_exe().context(
        "读取当前 ValStretch exe 路径失败，无法请求管理员启动。请确认程序位于已完整解压的固定目录后重试",
    )?;
    validate_executable_path(&executable)?;
    let executable_wide = path_to_wide(&executable);
    let parameters = wide_null(ELEVATED_RESTART_ARG);
    let verb = wide_null("runas");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(executable_wide.as_ptr()),
            PCWSTR(parameters.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as usize <= 32 {
        let error = windows::core::Error::from_thread();
        bail!(
            "请求管理员启动 ValStretch 失败（exe: {}，ShellExecuteW 返回值: {}，系统错误: {}）。请右键该 exe 选择“以管理员身份运行”，在 UAC 提示中选择“是”；若仍失败，请检查 UAC、组织策略或安全软件是否阻止提权",
            executable.display(),
            result.0 as isize,
            error
        );
    }
    Ok(RelaunchOutcome::Launched)
}

#[cfg(not(windows))]
pub fn prompt_and_relaunch(
    _language: Language,
    _purpose: ElevationPurpose,
) -> Result<RelaunchOutcome> {
    bail!("管理员提权仅支持 Windows；当前平台不能启动管理员实例")
}

#[cfg(windows)]
fn validate_executable_path(path: &Path) -> Result<()> {
    if !path.is_file() {
        bail!(
            "当前 ValStretch exe 不存在或不是普通文件: {}。请先完整解压发布目录，再从固定目录启动",
            path.display()
        );
    }
    let normalized = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let temp = std::env::temp_dir()
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if normalized == temp || normalized.starts_with(&format!("{temp}\\")) {
        bail!(
            "当前 ValStretch exe 位于临时目录: {}。请先完整解压到固定目录，再重试管理员操作",
            path.display()
        );
    }
    Ok(())
}

#[cfg(windows)]
fn path_to_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purpose_keys_are_stable() {
        assert_eq!(
            ElevationPurpose::ManualMonitor.i18n_key(),
            "elevation.purpose_manual_monitor"
        );
        assert_eq!(
            ElevationPurpose::AutoMonitor.i18n_key(),
            "elevation.purpose_auto_monitor"
        );
        assert_eq!(
            ElevationPurpose::PendingMonitorRecovery.i18n_key(),
            "elevation.purpose_pending_recovery"
        );
    }
}
