use std::path::Path;

const HRESULT_MOD_NOT_FOUND: u32 = 0x8007_007e;
const HRESULT_DLL_NOT_FOUND: u32 = 0x8007_0485;

fn format_nvcpl_load_failure(
    dll_path: &Path,
    dll_present: Option<bool>,
    error_code: u32,
    error_detail: &str,
) -> String {
    let cause = format!(
        "无法加载 NVIDIA App 组件 nvcpl.dll（{}）: {error_detail}",
        dll_path.display()
    );
    if dll_present == Some(false)
        || matches!(error_code, HRESULT_MOD_NOT_FOUND | HRESULT_DLL_NOT_FOUND)
    {
        format!(
            "{cause}。nvcpl.dll 由 NVIDIA App 提供；请前往 NVIDIA 官网下载并安装最新版 NVIDIA App。若已安装，请修复或重新安装 NVIDIA App。安装完成后，请重新启动 ValStretch 再试"
        )
    } else {
        format!(
            "{cause}。请更新或修复 NVIDIA App 和 NVIDIA 显卡驱动，并确认安全软件未阻止该文件；处理完成后，请重新启动 ValStretch 再试"
        )
    }
}

#[cfg(windows)]
pub(crate) fn load_nvcpl_module() -> anyhow::Result<windows::Win32::Foundation::HMODULE> {
    use anyhow::anyhow;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::LibraryLoader::{
        LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    let program_files = std::env::var_os("ProgramFiles").ok_or_else(|| {
        anyhow!(
            "无法定位 NVIDIA App 组件 nvcpl.dll：ProgramFiles 环境变量不存在。请在 Windows 系统环境变量中恢复 ProgramFiles，重新登录 Windows 后再启动 ValStretch"
        )
    })?;
    let dll_path = std::path::PathBuf::from(program_files)
        .join("NVIDIA Corporation")
        .join("NVIDIA App")
        .join("NvCpl")
        .join("nvcpl.dll");
    let dll_present = dll_path.metadata().map(|metadata| metadata.is_file()).ok();
    let wide_path = dll_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();

    unsafe {
        LoadLibraryExW(
            PCWSTR(wide_path.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map_err(|error| {
        anyhow!(format_nvcpl_load_failure(
            &dll_path,
            dll_present,
            error.code().0 as u32,
            &error.to_string(),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn missing_nvcpl_component_guides_user_to_install_nvidia_app() {
        let path = Path::new(r"C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll");
        let message = format_nvcpl_load_failure(
            path,
            Some(false),
            0x8007_007e,
            "找不到指定的模块。 (0x8007007E)",
        );

        assert!(message.contains(path.to_str().unwrap()));
        assert!(message.contains("找不到指定的模块"));
        assert!(message.contains("NVIDIA 官网"));
        assert!(message.contains("下载并安装最新版 NVIDIA App"));
        assert!(message.contains("重新启动 ValStretch 再试"));
    }

    #[test]
    fn missing_dependency_uses_the_same_nvidia_app_guidance() {
        let message = format_nvcpl_load_failure(
            Path::new("nvcpl.dll"),
            Some(true),
            0x8007_0485,
            "找不到指定的 DLL。 (0x80070485)",
        );

        assert!(message.contains("下载并安装最新版 NVIDIA App"));
    }

    #[test]
    fn unrelated_load_failure_does_not_claim_nvidia_app_is_missing() {
        let message = format_nvcpl_load_failure(
            Path::new("nvcpl.dll"),
            None,
            0x8007_0005,
            "拒绝访问。 (0x80070005)",
        );

        assert!(!message.contains("下载并安装"));
        assert!(message.contains("安全软件"));
        assert!(message.contains("重新启动 ValStretch 再试"));
    }
}
