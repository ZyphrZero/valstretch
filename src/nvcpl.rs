//! `nvcpl.dll`（NVIDIA 控制面板 API）定位、加载与符号绑定。
//!
//! `nvcpl.dll` 不是 NVIDIA App 独有组件：NVIDIA App 把它放在自己的 `NvCpl` 目录，传统
//! NVIDIA 控制面板放在 `Control Panel Client`，早期驱动会安装到 `System32`，并在
//! `HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path` 登记所在目录。本模块按固定
//! 顺序探测这些位置，因此只安装了驱动 + 控制面板、没有 NVIDIA App 的机器同样可以使用
//! CT（custom timing）与缩放设置接口。
//!
//! 探测是显式的：每个候选位置的存在性、元数据、加载、缺导出和初始化错误都会保留，
//! 全部失败时合并上报，不做静默降级，也不用"未安装 NVIDIA App"掩盖真实失败原因。
//! [`NvCplLibrary::load_first_usable`] 由调用方声明所需能力，只有完成全部符号绑定并成功
//! 初始化的候选才会交给业务层；缺符号时错误里带上实际加载来源，避免让用户去修一个并不
//! 相关的组件。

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
    /// 失败发生的阶段；`None` 仅表示候选文件不存在且无需加载。
    pub(crate) error: Option<NvCplLoadError>,
}

/// NVIDIA 控制面板候选探测失败的阶段。
///
/// 候选只有在完成 `LoadLibraryExW`、所需导出绑定和 `NvCplApiInit` 后才会被选中。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NvCplCandidateStage {
    Metadata,
    Load,
    MissingSymbol,
    Init,
}

impl NvCplCandidateStage {
    const fn label(self) -> &'static str {
        match self {
            Self::Metadata => "读取元数据",
            Self::Load => "加载 DLL",
            Self::MissingSymbol => "绑定所需接口",
            Self::Init => "初始化 NvCpl API",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NvCplLoadError {
    pub(crate) code: u32,
    pub(crate) detail: String,
    pub(crate) stage: NvCplCandidateStage,
}

/// 候选 DLL 在能力绑定或初始化阶段失败时返回给加载器的错误。
#[derive(Debug, Clone)]
pub(crate) struct NvCplCandidateError {
    pub(crate) stage: NvCplCandidateStage,
    pub(crate) detail: String,
}

impl NvCplCandidateError {
    fn missing_symbol(origin: &str, path: &Path, symbol: &str) -> Self {
        Self {
            stage: NvCplCandidateStage::MissingSymbol,
            detail: format_missing_symbol(origin, path, symbol),
        }
    }

    fn init(origin: &str, path: &Path, status: i32) -> Self {
        Self {
            stage: NvCplCandidateStage::Init,
            detail: format_init_failure(origin, path, status),
        }
    }
}

impl std::fmt::Display for NvCplCandidateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for NvCplCandidateError {}

#[derive(Debug)]
struct NvCplProbeFailure {
    present: bool,
    error: Option<NvCplLoadError>,
}

/// 依次探测候选，直到一个候选完整满足调用方能力。
///
/// 该纯逻辑层让生产加载和测试共享“失败后继续、成功才选中”的控制流。
fn select_first_usable<T, F>(
    candidates: &[NvCplCandidate],
    mut probe: F,
) -> std::result::Result<(usize, T), Vec<NvCplAttempt>>
where
    F: FnMut(&NvCplCandidate) -> std::result::Result<T, NvCplProbeFailure>,
{
    let mut attempts = Vec::with_capacity(candidates.len());
    for (index, candidate) in candidates.iter().enumerate() {
        match probe(candidate) {
            Ok(value) => return Ok((index, value)),
            Err(failure) => attempts.push(NvCplAttempt {
                candidate: candidate.clone(),
                present: failure.present,
                error: failure.error,
            }),
        }
    }
    Err(attempts)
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
        if candidates.iter().all(|existing| {
            !existing
                .path
                .to_string_lossy()
                .eq_ignore_ascii_case(&path.to_string_lossy())
        }) {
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
    if !attempt.present && attempt.error.is_none() {
        return true;
    }
    matches!(attempt.error.as_ref(), Some(error) if matches!(error.stage, NvCplCandidateStage::Load)
        && matches!(error.code, HRESULT_MOD_NOT_FOUND | HRESULT_DLL_NOT_FOUND))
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
                    "{origin}（{}，阶段：{}）: {}",
                    path.display(),
                    error.stage.label(),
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

/// `NvCplApiInit` 失败时的用户引导文案。
pub(crate) fn format_init_failure(origin: &str, path: &Path, status: i32) -> String {
    format!(
        "从{origin}加载的 nvcpl.dll（{}）初始化失败：NvCplApiInit 返回错误码 {status}。该控制面板组件可能与当前 NVIDIA 驱动版本不匹配，或被安全软件阻止；请更新/修复 NVIDIA 显卡驱动及控制面板组件，完成后重新启动 ValStretch 再试",
        path.display()
    )
}

#[cfg(windows)]
mod win {
    use super::{
        format_nvcpl_load_failure, nvcpl_candidates, select_first_usable, NvCplCandidateError,
        NvCplCandidateStage, NvCplLoadError, NvCplProbeFailure,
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
        /// 按 [`nvcpl_candidates`] 的顺序探测并加载第一个可加载的 `nvcpl.dll`。
        ///
        /// 业务调用应优先使用 [`Self::load_first_usable`]，声明所需导出并在候选内完成
        /// `NvCplApiInit`；这个无能力约束的入口仅保留给诊断探针和兼容调用点。
        #[cfg(test)]
        pub(crate) fn load() -> Result<Self> {
            Self::load_first_usable("nvcpl.dll", Ok)
        }

        /// 选择第一个真正满足调用方能力的控制面板 DLL。
        ///
        /// `bind_and_init` 必须在返回成功前绑定该能力所需的全部导出，并调用
        /// [`Self::check_init`] 验证 `NvCplApiInit`。缺少导出或初始化失败的候选会被
        /// 记录并继续探测后续路径；只有闭包成功返回的候选才会交给业务层。
        pub(crate) fn load_first_usable<T, F>(capability: &str, mut bind_and_init: F) -> Result<T>
        where
            F: FnMut(Self) -> std::result::Result<T, NvCplCandidateError>,
        {
            let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
            let system_dir =
                std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("System32"));
            let candidates = nvcpl_candidates(
                program_files.as_deref(),
                registry_nvcpl_dir().as_deref(),
                system_dir.as_deref(),
            );

            let selection = select_first_usable(&candidates, |candidate| {
                let (present, metadata_error) = match candidate.path.metadata() {
                    Ok(metadata) if metadata.is_file() => (true, None),
                    Ok(_) => (
                        false,
                        Some(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "候选路径不是文件",
                        )),
                    ),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Err(NvCplProbeFailure {
                            present: false,
                            error: None,
                        });
                    }
                    Err(error) => (true, Some(error)),
                };

                // 元数据读取被拒绝或路径类型异常时仍尝试加载，避免把 AccessDenied 等
                // 真实组件错误误报成“文件不存在”。
                let metadata_detail = metadata_error.as_ref().map(|error| {
                    format!(
                        "读取候选文件元数据失败（{}）",
                        error.to_string().trim_end_matches(['\r', '\n'])
                    )
                });

                let library = match load_from(&candidate.path) {
                    Ok(module) => Self {
                        module,
                        origin: candidate.origin,
                        path: candidate.path.clone(),
                    },
                    Err(error) => {
                        let detail = match metadata_detail {
                            Some(metadata) => format!(
                                "{metadata}；LoadLibraryExW: {}",
                                error.to_string().trim_end_matches(['\r', '\n'])
                            ),
                            None => error.to_string(),
                        };
                        return Err(NvCplProbeFailure {
                            present,
                            error: Some(NvCplLoadError {
                                code: metadata_error
                                    .as_ref()
                                    .and_then(|metadata| metadata.raw_os_error())
                                    .map(hresult_from_win32)
                                    .unwrap_or_else(|| error.code().0 as u32),
                                detail,
                                stage: if metadata_error.is_some() {
                                    NvCplCandidateStage::Metadata
                                } else {
                                    NvCplCandidateStage::Load
                                },
                            }),
                        });
                    }
                };

                match bind_and_init(library) {
                    Ok(value) => Ok(value),
                    Err(error) => {
                        let detail = match metadata_detail {
                            Some(metadata) => format!("{metadata}；{}", error.detail),
                            None => error.detail,
                        };
                        Err(NvCplProbeFailure {
                            present,
                            error: Some(NvCplLoadError {
                                code: 0,
                                detail,
                                stage: error.stage,
                            }),
                        })
                    }
                }
            });

            match selection {
                Ok((index, value)) => {
                    let candidate = &candidates[index];
                    crate::diagnostics::driver_component_loaded(capability, &candidate.path);
                    log::debug!(
                        "已从{}加载满足{}能力的 nvcpl.dll: {}",
                        candidate.origin,
                        capability,
                        candidate.path.display()
                    );
                    Ok(value)
                }
                Err(attempts) => {
                    let failure = format_nvcpl_load_failure(&attempts);
                    Err(anyhow!(
                        "无法加载满足“{capability}”能力的 NVIDIA 控制面板组件 nvcpl.dll：{failure}"
                    ))
                }
            }
        }

        /// 将 `NvCplApiInit` 的返回值归类为候选初始化阶段错误。
        pub(crate) fn check_init(
            &self,
            status: i32,
        ) -> std::result::Result<(), NvCplCandidateError> {
            if status == 0 {
                Ok(())
            } else {
                Err(NvCplCandidateError::init(self.origin, &self.path, status))
            }
        }

        /// 绑定一个导出符号。调用方必须按该导出的精确签名指定 `T`。
        ///
        /// # Safety
        ///
        /// `T` 必须与 `nvcpl.dll` 中 `symbol` 的真实调用约定和签名一致。
        pub(crate) unsafe fn symbol<T>(
            &self,
            name: PCSTR,
            symbol: &str,
        ) -> std::result::Result<T, NvCplCandidateError> {
            let proc = GetProcAddress(self.module, name).ok_or_else(|| {
                NvCplCandidateError::missing_symbol(self.origin, &self.path, symbol)
            })?;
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

    fn hresult_from_win32(code: i32) -> u32 {
        let code = code as u32;
        if code == 0 {
            0
        } else {
            0x8007_0000 | code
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

        unsafe {
            let mut raw = HKEY::default();
            let subkey = wide(r"SOFTWARE\NVIDIA Corporation\Global\NvCplApi");
            let name = wide("Path");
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
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| u16::from_le_bytes(*pair))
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
                stage: NvCplCandidateStage::Load,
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
    fn duplicate_paths_are_compared_case_insensitively_like_windows() {
        let candidates = nvcpl_candidates(
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(
                r"c:\program files\nvidia corporation\CONTROL PANEL CLIENT",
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

    #[test]
    fn init_failure_points_at_the_loaded_component_and_retry_action() {
        let message = format_init_failure(
            "NVIDIA 控制面板",
            Path::new(r"C:\Program Files\NVIDIA Corporation\Control Panel Client\nvcpl.dll"),
            -123,
        );

        assert!(message.contains("NvCplApiInit"));
        assert!(message.contains("-123"));
        assert!(message.contains("Control Panel Client"));
        assert!(message.contains("重新启动 ValStretch 再试"));
    }

    #[test]
    fn missing_symbol_and_init_errors_are_not_classified_as_missing_files() {
        let attempts = [
            NvCplAttempt {
                candidate: NvCplCandidate {
                    origin: "NVIDIA App",
                    path: PathBuf::from(r"C:\NvCpl\nvcpl.dll"),
                },
                present: true,
                error: Some(NvCplLoadError {
                    code: 0,
                    detail: "缺少 NvCplApiCTCalc".to_string(),
                    stage: NvCplCandidateStage::MissingSymbol,
                }),
            },
            NvCplAttempt {
                candidate: NvCplCandidate {
                    origin: "NVIDIA 控制面板",
                    path: PathBuf::from(r"C:\NvCpl2\nvcpl.dll"),
                },
                present: true,
                error: Some(NvCplLoadError {
                    code: 0,
                    detail: "NvCplApiInit 返回错误码 -1".to_string(),
                    stage: NvCplCandidateStage::Init,
                }),
            },
        ];
        let message = format_nvcpl_load_failure(&attempts);

        assert!(message.contains("阶段：绑定所需接口"));
        assert!(message.contains("阶段：初始化 NvCpl API"));
        assert!(!message.contains("重新安装 NVIDIA 显卡驱动并保留控制面板组件"));
    }

    #[test]
    fn metadata_failure_is_not_install_guidance_even_when_load_reports_missing_dependency() {
        let message = format_nvcpl_load_failure(&[NvCplAttempt {
            candidate: NvCplCandidate {
                origin: "NVIDIA 控制面板",
                path: PathBuf::from(r"C:\NVIDIA\Control Panel Client\nvcpl.dll"),
            },
            present: true,
            error: Some(NvCplLoadError {
                code: HRESULT_MOD_NOT_FOUND,
                detail: "读取元数据被拒绝；LoadLibraryExW 找不到依赖 DLL".to_string(),
                stage: NvCplCandidateStage::Metadata,
            }),
        }]);

        assert!(message.contains("读取元数据"));
        assert!(message.contains("修复 NVIDIA 显卡驱动"));
        assert!(!message.contains("重新安装 NVIDIA 显卡驱动并保留控制面板组件"));
    }

    #[test]
    fn candidate_selection_continues_after_missing_symbol_and_init_failure() {
        let candidates = vec![
            NvCplCandidate {
                origin: "NVIDIA App",
                path: PathBuf::from(r"C:\app\nvcpl.dll"),
            },
            NvCplCandidate {
                origin: "NVIDIA 控制面板",
                path: PathBuf::from(r"C:\control-panel\nvcpl.dll"),
            },
            NvCplCandidate {
                origin: "Windows 系统目录",
                path: PathBuf::from(r"C:\Windows\System32\nvcpl.dll"),
            },
        ];

        let selected = select_first_usable(&candidates, |candidate| {
            if candidate.origin == "NVIDIA App" {
                Err(NvCplProbeFailure {
                    present: true,
                    error: Some(NvCplLoadError {
                        code: 0,
                        detail: "缺少 NvCplApiCTCalc".to_string(),
                        stage: NvCplCandidateStage::MissingSymbol,
                    }),
                })
            } else if candidate.origin == "NVIDIA 控制面板" {
                Err(NvCplProbeFailure {
                    present: true,
                    error: Some(NvCplLoadError {
                        code: 0,
                        detail: "NvCplApiInit 返回错误码 -1".to_string(),
                        stage: NvCplCandidateStage::Init,
                    }),
                })
            } else {
                Ok("control path usable")
            }
        })
        .expect("后续完整候选必须被选中");

        assert_eq!(selected.0, 2);
        assert_eq!(selected.1, "control path usable");
    }

    #[test]
    fn candidate_selection_aggregates_all_capability_failures() {
        let candidates = vec![
            NvCplCandidate {
                origin: "NVIDIA App",
                path: PathBuf::from(r"C:\app\nvcpl.dll"),
            },
            NvCplCandidate {
                origin: "NVIDIA 控制面板",
                path: PathBuf::from(r"C:\control-panel\nvcpl.dll"),
            },
        ];

        let attempts = select_first_usable::<(), _>(&candidates, |_| {
            Err(NvCplProbeFailure {
                present: true,
                error: Some(NvCplLoadError {
                    code: 0,
                    detail: "能力不可用".to_string(),
                    stage: NvCplCandidateStage::MissingSymbol,
                }),
            })
        })
        .expect_err("所有候选失败时必须聚合错误");

        assert_eq!(attempts.len(), 2);
        let message = format_nvcpl_load_failure(&attempts);
        assert!(message.contains(r"C:\app\nvcpl.dll"));
        assert!(message.contains(r"C:\control-panel\nvcpl.dll"));
        assert!(message.contains("能力不可用"));
    }
}
