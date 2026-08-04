//! `nvcpl.dll`（NVIDIA 控制面板 API）定位、加载与符号绑定。
//!
//! `nvcpl.dll` 不是 NVIDIA App 独有组件：NVIDIA App 把它放在自己的 `NvCpl` 目录，传统
//! NVIDIA 控制面板放在 `Control Panel Client`，早期驱动会安装到 `System32`，并在
//! `HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path` 登记所在目录。本模块按固定
//! 顺序探测这些位置，因此只安装了驱动 + 控制面板、没有 NVIDIA App 的机器同样可以使用
//! CT（custom timing）与缩放设置接口。
//!
//! 探测是显式的：每个候选位置的存在性与加载错误都会保留，全部失败时合并上报，不做静默
//! 降级，也不用"未安装 NVIDIA App"掩盖真实失败原因。加载成功后由 [`NvCplLibrary`] 统一
//! 持有模块句柄并绑定符号，缺符号时错误里带上实际加载来源，避免让用户去修一个并不相关
//! 的组件。

use std::path::{Path, PathBuf};

const HRESULT_MOD_NOT_FOUND: u32 = 0x8007_007e;
const HRESULT_DLL_NOT_FOUND: u32 = 0x8007_0485;

/// `nvcpl.dll` 的一个候选位置及其来源说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NvCplCandidate {
    /// 候选来源的人类可读名称，用于错误信息。
    pub(crate) origin: &'static str,
    pub(crate) path: PathBuf,
}

/// 已探测过的候选位置：文件是否存在，以及尝试加载时的错误。
#[derive(Debug, Clone)]
pub(crate) struct NvCplAttempt {
    pub(crate) candidate: NvCplCandidate,
    pub(crate) present: bool,
    /// `None` 表示文件不存在，因此没有尝试加载。
    pub(crate) error: Option<NvCplLoadError>,
}

#[derive(Debug, Clone)]
pub(crate) struct NvCplLoadError {
    pub(crate) code: u32,
    pub(crate) detail: String,
}

/// 按优先级列出 `nvcpl.dll` 的候选位置。
///
/// 顺序固定：NVIDIA App → 传统 NVIDIA 控制面板 → 注册表登记目录 → `System32`。NVIDIA App
/// 优先是因为它与最新驱动一起更新、接口最完整；后三项覆盖只安装驱动和控制面板的机器。
pub(crate) fn nvcpl_candidates(
    program_files: Option<&Path>,
    registry_dir: Option<&Path>,
    system_dir: Option<&Path>,
) -> Vec<NvCplCandidate> {
    let mut candidates: Vec<NvCplCandidate> = Vec::new();
    let mut push = |origin: &'static str, path: PathBuf| {
        if candidates.iter().all(|existing| existing.path != path) {
            candidates.push(NvCplCandidate { origin, path });
        }
    };

    if let Some(root) = program_files {
        let nvidia = root.join("NVIDIA Corporation");
        push(
            "NVIDIA App",
            nvidia.join("NVIDIA App").join("NvCpl").join("nvcpl.dll"),
        );
        push(
            "NVIDIA 控制面板",
            nvidia.join("Control Panel Client").join("nvcpl.dll"),
        );
    }
    if let Some(dir) = registry_dir {
        push("NVIDIA 驱动注册表登记目录", dir.join("nvcpl.dll"));
    }
    if let Some(dir) = system_dir {
        push("Windows 系统目录", dir.join("nvcpl.dll"));
    }

    candidates
}

/// 判断某次尝试是否表示"组件或其依赖缺失"，而不是权限、损坏等其他原因。
fn is_missing_module(attempt: &NvCplAttempt) -> bool {
    if !attempt.present {
        return true;
    }
    matches!(
        attempt.error.as_ref().map(|error| error.code),
        Some(HRESULT_MOD_NOT_FOUND | HRESULT_DLL_NOT_FOUND)
    )
}

/// 汇总所有候选位置的失败原因，并给出可执行的下一步。
pub(crate) fn format_nvcpl_load_failure(attempts: &[NvCplAttempt]) -> String {
    if attempts.is_empty() {
        return "无法定位 NVIDIA 控制面板组件 nvcpl.dll：ProgramFiles 环境变量、NVIDIA 驱动注册表项和 Windows 系统目录都不可读，没有可探测的安装位置。请在 Windows 系统环境变量中恢复 ProgramFiles 并检查注册表读取权限，重新登录 Windows 后再启动 ValStretch 再试".to_string();
    }

    let details = attempts
        .iter()
        .map(|attempt| {
            let NvCplCandidate { origin, path } = &attempt.candidate;
            match (&attempt.error, attempt.present) {
                (Some(error), _) => format!(
                    "{origin}（{}）: {}",
                    path.display(),
                    error.detail.trim_end_matches(['\r', '\n'])
                ),
                (None, true) => format!("{origin}（{}）: 未尝试加载", path.display()),
                (None, false) => format!("{origin}（{}）: 文件不存在", path.display()),
            }
        })
        .collect::<Vec<_>>()
        .join("；");

    let cause = format!("无法加载 NVIDIA 控制面板组件 nvcpl.dll：{details}");
    if attempts.iter().all(is_missing_module) {
        format!(
            "{cause}。nvcpl.dll 随 NVIDIA 驱动的控制面板组件或 NVIDIA App 一起安装；请重新安装 NVIDIA 显卡驱动并保留控制面板组件，或从 NVIDIA 官网安装 NVIDIA App。安装完成后，请重新启动 ValStretch 再试"
        )
    } else {
        format!(
            "{cause}。请更新或修复 NVIDIA 显卡驱动与控制面板组件，并确认安全软件未阻止该文件；处理完成后，请重新启动 ValStretch 再试"
        )
    }
}

/// 已加载的 `nvcpl.dll` 缺少某个导出时的错误文案。
///
/// 组件本身存在但版本过旧时，用户要修的是驱动/控制面板版本，而不是"安装某个软件"。
pub(crate) fn format_missing_symbol(origin: &str, path: &Path, symbol: &str) -> String {
    format!(
        "从{origin}加载的 nvcpl.dll（{}）缺少 {symbol} 接口，该组件版本过旧。请更新 NVIDIA 显卡驱动及其控制面板组件，或从 NVIDIA 官网安装最新版 NVIDIA App 以获得完整接口；完成后请重新启动 ValStretch 再试",
        path.display()
    )
}

#[cfg(windows)]
mod win {
    use super::{
        format_missing_symbol, format_nvcpl_load_failure, nvcpl_candidates, NvCplAttempt,
        NvCplLoadError,
    };
    use anyhow::{anyhow, Result};
    use std::path::PathBuf;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    /// 已加载的 `nvcpl.dll`，同时记录来源以便错误信息指向正确的组件。
    pub(crate) struct NvCplLibrary {
        module: HMODULE,
        origin: &'static str,
        path: PathBuf,
    }

    impl NvCplLibrary {
        /// 按 [`nvcpl_candidates`] 的顺序探测并加载第一个可用的 `nvcpl.dll`。
        pub(crate) fn load() -> Result<Self> {
            let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
            let system_dir =
                std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("System32"));
            let candidates = nvcpl_candidates(
                program_files.as_deref(),
                registry_nvcpl_dir().as_deref(),
                system_dir.as_deref(),
            );

            let mut attempts = Vec::with_capacity(candidates.len());
            for candidate in candidates {
                let present = candidate
                    .path
                    .metadata()
                    .map(|metadata| metadata.is_file())
                    .unwrap_or(false);
                if !present {
                    attempts.push(NvCplAttempt {
                        candidate,
                        present,
                        error: None,
                    });
                    continue;
                }

                match load_from(&candidate.path) {
                    Ok(module) => {
                        log::debug!(
                            "已从{}加载 nvcpl.dll: {}",
                            candidate.origin,
                            candidate.path.display()
                        );
                        return Ok(Self {
                            module,
                            origin: candidate.origin,
                            path: candidate.path,
                        });
                    }
                    Err(error) => attempts.push(NvCplAttempt {
                        candidate,
                        present,
                        error: Some(NvCplLoadError {
                            code: error.code().0 as u32,
                            detail: error.to_string(),
                        }),
                    }),
                }
            }

            Err(anyhow!(format_nvcpl_load_failure(&attempts)))
        }

        /// 绑定一个导出符号。调用方必须按该导出的精确签名指定 `T`。
        ///
        /// # Safety
        ///
        /// `T` 必须与 `nvcpl.dll` 中 `symbol` 的真实调用约定和签名一致。
        pub(crate) unsafe fn symbol<T>(&self, name: PCSTR, symbol: &str) -> Result<T> {
            let proc = GetProcAddress(self.module, name)
                .ok_or_else(|| anyhow!(format_missing_symbol(self.origin, &self.path, symbol)))?;
            Ok(std::mem::transmute_copy(&proc))
        }
    }

    impl Drop for NvCplLibrary {
        fn drop(&mut self) {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }

    fn load_from(path: &std::path::Path) -> windows::core::Result<HMODULE> {
        use std::os::windows::ffi::OsStrExt;

        let wide = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        unsafe {
            LoadLibraryExW(
                PCWSTR(wide.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
    }

    /// 读取 `HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path`。
    ///
    /// 这是 NVIDIA 控制面板 API 官方文档记录的定位方式；键缺失属于正常情况（新驱动不再
    /// 写入），因此只返回 `None` 让调用方继续探测其他位置。
    fn registry_nvcpl_dir() -> Option<PathBuf> {
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
            KEY_QUERY_VALUE, REG_SZ, REG_VALUE_TYPE,
        };

        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain(std::iter::once(0)).collect()
        }

        let subkey = wide(r"SOFTWARE\NVIDIA Corporation\Global\NvCplApi");
        let name = wide("Path");
        unsafe {
            let mut raw = HKEY::default();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut raw,
            )
            .ok()
            .is_err()
            {
                return None;
            }

            let mut kind = REG_VALUE_TYPE::default();
            let mut size = 0u32;
            let probe = RegQueryValueExW(
                raw,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            );
            let value = if probe.is_ok() && kind == REG_SZ && size >= 2 {
                let mut bytes = vec![0u8; size as usize];
                let read = RegQueryValueExW(
                    raw,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(bytes.as_mut_ptr()),
                    Some(&mut size),
                );
                if read.is_ok() {
                    let units = bytes[..(size as usize).min(bytes.len())]
                        .chunks_exact(2)
                        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                        .take_while(|unit| *unit != 0)
                        .collect::<Vec<_>>();
                    Some(String::from_utf16_lossy(&units))
                } else {
                    None
                }
            } else {
                None
            };
            let _ = RegCloseKey(raw);

            value
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
                .map(PathBuf::from)
        }
    }
}

#[cfg(windows)]
pub(crate) use win::NvCplLibrary;

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(
        origin: &'static str,
        path: &str,
        present: bool,
        error: Option<(u32, &str)>,
    ) -> NvCplAttempt {
        NvCplAttempt {
            candidate: NvCplCandidate {
                origin,
                path: PathBuf::from(path),
            },
            present,
            error: error.map(|(code, detail)| NvCplLoadError {
                code,
                detail: detail.to_string(),
            }),
        }
    }

    #[test]
    fn candidates_cover_nvidia_app_control_panel_registry_and_system32() {
        let candidates = nvcpl_candidates(
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(r"C:\Program Files\NVIDIA Corporation\NvCpl")),
            Some(Path::new(r"C:\Windows\System32")),
        );

        let paths: Vec<String> = candidates
            .iter()
            .map(|candidate| candidate.path.display().to_string())
            .collect();
        assert_eq!(
            paths,
            vec![
                r"C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll".to_string(),
                r"C:\Program Files\NVIDIA Corporation\Control Panel Client\nvcpl.dll".to_string(),
                r"C:\Program Files\NVIDIA Corporation\NvCpl\nvcpl.dll".to_string(),
                r"C:\Windows\System32\nvcpl.dll".to_string(),
            ]
        );
    }

    #[test]
    fn control_panel_client_is_probed_without_nvidia_app_installed() {
        let candidates = nvcpl_candidates(Some(Path::new(r"C:\Program Files")), None, None);

        assert!(candidates
            .iter()
            .any(|candidate| candidate.origin == "NVIDIA 控制面板"
                && candidate.path.ends_with(r"Control Panel Client\nvcpl.dll")));
    }

    #[test]
    fn duplicate_registry_directory_is_probed_once() {
        let candidates = nvcpl_candidates(
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(
                r"C:\Program Files\NVIDIA Corporation\Control Panel Client",
            )),
            None,
        );

        assert_eq!(candidates.len(), 2);
    }

    #[test]
    fn missing_everywhere_guides_user_to_reinstall_driver_or_nvidia_app() {
        let message = format_nvcpl_load_failure(&[
            attempt(
                "NVIDIA App",
                r"C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll",
                false,
                None,
            ),
            attempt(
                "NVIDIA 控制面板",
                r"C:\Program Files\NVIDIA Corporation\Control Panel Client\nvcpl.dll",
                false,
                None,
            ),
        ]);

        assert!(message.contains(r"NVIDIA App\NvCpl\nvcpl.dll"));
        assert!(message.contains(r"Control Panel Client\nvcpl.dll"));
        assert!(message.contains("文件不存在"));
        assert!(message.contains("重新安装 NVIDIA 显卡驱动并保留控制面板组件"));
        assert!(message.contains("重新启动 ValStretch 再试"));
    }

    #[test]
    fn non_missing_failure_does_not_ask_the_user_to_install_anything() {
        let message = format_nvcpl_load_failure(&[
            attempt("NVIDIA App", r"X:\NvCpl\nvcpl.dll", false, None),
            attempt(
                "NVIDIA 控制面板",
                r"C:\Program Files\NVIDIA Corporation\Control Panel Client\nvcpl.dll",
                true,
                Some((0x8007_0005, "拒绝访问。 (0x80070005)")),
            ),
        ]);

        assert!(!message.contains("安装 NVIDIA App"));
        assert!(message.contains("拒绝访问"));
        assert!(message.contains("安全软件"));
    }

    #[test]
    fn missing_dependency_keeps_the_install_guidance() {
        let message = format_nvcpl_load_failure(&[attempt(
            "Windows 系统目录",
            r"C:\Windows\System32\nvcpl.dll",
            true,
            Some((0x8007_0485, "找不到指定的 DLL。 (0x80070485)")),
        )]);

        assert!(message.contains("找不到指定的 DLL"));
        assert!(message.contains("重新安装 NVIDIA 显卡驱动"));
    }

    #[test]
    fn unprobeable_environment_explains_why_nothing_was_tried() {
        let message = format_nvcpl_load_failure(&[]);

        assert!(message.contains("没有可探测的安装位置"));
        assert!(message.contains("重新登录 Windows"));
    }

    #[test]
    fn missing_symbol_points_at_the_component_that_was_actually_loaded() {
        let message = format_missing_symbol(
            "NVIDIA 控制面板",
            Path::new(r"C:\Program Files\NVIDIA Corporation\Control Panel Client\nvcpl.dll"),
            "NvCplApiCTCalc",
        );

        assert!(message.contains("NVIDIA 控制面板"));
        assert!(message.contains(r"Control Panel Client\nvcpl.dll"));
        assert!(message.contains("NvCplApiCTCalc"));
        assert!(message.contains("版本过旧"));
        assert!(message.contains("重新启动 ValStretch 再试"));
    }
}
