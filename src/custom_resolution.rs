//! 禁用监视器路线专用的 NVIDIA custom display 管理。
//!
//! 创建和删除沿用 NVIDIA App 自己的 custom timing (CT) API，并通过 NVAPI 重新枚举
//! 驱动目录。保存时还会发布逻辑分辨率到 unsupported-resolution cache，确保 Windows
//! 与 NVIDIA App 都能看到该模式；任何一步失败都会用同一 CT API 回滚。
//! 本模块不调用现有 `display::set_resolution`，也不触碰游戏 ini/cfg 路线。

use crate::display_target::RationalRefreshRate;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// 新路线要创建的 custom display 源模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomResolutionSpec {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub refresh_rate: RationalRefreshRate,
}

impl CustomResolutionSpec {
    pub fn new(width: u32, height: u32, depth: u32, refresh_rate: RationalRefreshRate) -> Self {
        Self {
            width,
            height,
            depth,
            refresh_rate,
        }
    }

    pub fn validate(self) -> Result<()> {
        validate_spec(self)
    }
}

/// NVAPI custom display 的语义 fingerprint，用于确认所有权并精确删除本次创建项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModeFingerprint {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub color_format: i32,
    pub src_x_bits: u32,
    pub src_y_bits: u32,
    pub src_width_bits: u32,
    pub src_height_bits: u32,
    pub x_ratio_bits: u32,
    pub y_ratio_bits: u32,
    pub h_visible: u16,
    pub h_border: u16,
    pub h_front_porch: u16,
    pub h_sync_width: u16,
    pub h_total: u16,
    pub h_sync_polarity: u8,
    pub v_visible: u16,
    pub v_border: u16,
    pub v_front_porch: u16,
    pub v_sync_width: u16,
    pub v_total: u16,
    pub v_sync_polarity: u8,
    pub interlaced: u16,
    pub pixel_clock_10khz: u32,
    pub timing_flags: u32,
    pub logical_refresh_hz: u16,
    pub physical_refresh_millihz: u32,
    pub aspect: u32,
    pub repetition: u16,
    pub timing_status: u32,
    pub timing_name: String,
    pub hw_mode_set_only: bool,
}

// NVAPI 会在保存时规范化 timing；语义匹配只确认请求，所有权仍由枚举目录增量确定。
fn same_requested_mode(expected: &CustomModeFingerprint, actual: &CustomModeFingerprint) -> bool {
    const MAX_REFRESH_DRIFT_MILLIHZ: u32 = 50;

    expected.width == actual.width
        && expected.height == actual.height
        && expected.depth == actual.depth
        && expected.x_ratio_bits == actual.x_ratio_bits
        && expected.y_ratio_bits == actual.y_ratio_bits
        && expected.h_visible == actual.h_visible
        && expected.v_visible == actual.v_visible
        && expected.interlaced == actual.interlaced
        && expected.logical_refresh_hz == actual.logical_refresh_hz
        && expected
            .physical_refresh_millihz
            .abs_diff(actual.physical_refresh_millihz)
            <= MAX_REFRESH_DRIFT_MILLIHZ
}

/// 枚举指定 NVIDIA display ID 上保存的 custom display。
pub fn enumerate_custom_modes(display_id: u32) -> Result<Vec<CustomModeFingerprint>> {
    imp::enumerate_custom_modes(display_id)
}

/// 只读计算目标 timing，并确认相同 custom display 尚不存在。
pub fn prepare_custom_mode(
    display_id: u32,
    spec: CustomResolutionSpec,
) -> Result<CustomModeFingerprint> {
    spec.validate()?;
    imp::prepare_custom_mode(display_id, spec)
}

/// 计算并保存一个此前不存在的 custom display。
pub fn create_and_apply_custom_mode(
    display_id: u32,
    spec: CustomResolutionSpec,
) -> Result<CustomModeFingerprint> {
    let expected = prepare_custom_mode(display_id, spec)?;
    create_and_apply_prepared_custom_mode(display_id, spec, &expected)
}

/// 保存一个由 [`prepare_custom_mode`] 计算的模式，返回驱动重新枚举出的 fingerprint。
pub fn create_and_apply_prepared_custom_mode(
    display_id: u32,
    spec: CustomResolutionSpec,
    expected: &CustomModeFingerprint,
) -> Result<CustomModeFingerprint> {
    spec.validate()?;
    imp::create_and_apply_prepared_custom_mode(display_id, spec, expected)
}

/// 精确删除与 fingerprint 匹配的 custom display。
pub fn delete_custom_mode(display_id: u32, fingerprint: &CustomModeFingerprint) -> Result<()> {
    imp::delete_custom_mode(display_id, fingerprint)
}

/// 将已存在于 NVIDIA custom timing 目录、但尚未被 Windows 枚举的逻辑模式重新发布。
pub fn publish_existing_custom_mode(fingerprint: &CustomModeFingerprint) -> Result<()> {
    imp::publish_existing_custom_mode(fingerprint)
}

/// 若精确模式存在则删除并返回 `true`；不存在返回 `false`；多个匹配项直接报错。
pub fn delete_custom_mode_if_present(
    display_id: u32,
    fingerprint: &CustomModeFingerprint,
) -> Result<bool> {
    imp::delete_custom_mode_if_present(display_id, fingerprint)
}

fn validate_spec(spec: CustomResolutionSpec) -> Result<()> {
    anyhow::ensure!(spec.width > 0, "custom mode width 必须大于 0");
    anyhow::ensure!(spec.height > 0, "custom mode height 必须大于 0");
    anyhow::ensure!(
        spec.width <= u16::MAX as u32 && spec.height <= u16::MAX as u32,
        "custom mode {}x{} 超出 NV_TIMING 的 u16 可见尺寸范围",
        spec.width,
        spec.height
    );
    anyhow::ensure!(
        matches!(spec.depth, 0 | 8 | 16 | 32),
        "custom mode depth 只允许 0/8/16/32，当前为 {}",
        spec.depth
    );
    anyhow::ensure!(
        spec.refresh_rate.denominator != 0,
        "custom mode 刷新率分母不能为 0"
    );
    let refresh_hz = spec.refresh_rate.numerator as f64 / spec.refresh_rate.denominator as f64;
    anyhow::ensure!(
        (1.0..=1000.0).contains(&refresh_hz),
        "custom mode 刷新率必须在 1..=1000 Hz，当前为 {refresh_hz:.6} Hz"
    );
    Ok(())
}

#[cfg(windows)]
mod imp {
    use super::{same_requested_mode, CustomModeFingerprint, CustomResolutionSpec};
    use crate::nvapi::{NvApi, OK as NVAPI_OK};
    use anyhow::{bail, Context, Result};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{s, PCSTR, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    #[cfg(test)]
    const GET_TIMING_ID: u32 = 0x1751_67E9;
    const ENUM_CUSTOM_DISPLAY_ID: u32 = 0xA207_2D59;

    const NVAPI_END_ENUMERATION: i32 = -7;
    #[cfg(test)]
    const NV_TIMING_OVERRIDE_AUTO: i32 = 1;
    #[cfg(test)]
    const NV_SCALING_GPU_SCALING_TO_CLOSEST: u32 = 1;
    const MAX_CUSTOM_MODES: u32 = 4096;

    const NVCPL_OK: i32 = 0;
    const NVCPL_TIMING_FORMULA_AUTO: u32 = 0;
    const NVCPL_CT_SET: u32 = 1;
    const NVCPL_CT_REVERT: u32 = 2;
    const NVCPL_CT_SAVE: u32 = 6;
    const NVCPL_CT_DELETE: u32 = 1;
    const NVCPL_CUSTOM_RESOLUTION_FLAG: u32 = 8;

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct NvViewportF {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct NvTimingExt {
        flag: u32,
        rr: u16,
        rrx1k: u32,
        aspect: u32,
        rep: u16,
        status: u32,
        name: [u8; 40],
    }

    impl Default for NvTimingExt {
        fn default() -> Self {
            unsafe { std::mem::zeroed() }
        }
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct NvTiming {
        h_visible: u16,
        h_border: u16,
        h_front_porch: u16,
        h_sync_width: u16,
        h_total: u16,
        h_sync_polarity: u8,
        v_visible: u16,
        v_border: u16,
        v_front_porch: u16,
        v_sync_width: u16,
        v_total: u16,
        v_sync_polarity: u8,
        interlaced: u16,
        pixel_clock_10khz: u32,
        etc: NvTimingExt,
    }

    // 官方 bitfield、匿名 union、末尾 bitfield 在 MSVC ABI 中各占一个 u32。
    #[cfg(test)]
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct NvTimingFlag {
        interlaced_and_reserved: u32,
        format: u32,
        scaling: u32,
    }

    #[cfg(test)]
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct NvTimingInput {
        version: u32,
        width: u32,
        height: u32,
        refresh_rate: f32,
        flag: NvTimingFlag,
        timing_type: i32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct NvCustomDisplay {
        version: u32,
        width: u32,
        height: u32,
        depth: u32,
        color_format: i32,
        source_partition: NvViewportF,
        x_ratio: f32,
        y_ratio: f32,
        timing: NvTiming,
        flags: u32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    struct NvCplCustomTiming {
        size: u32,
        logical_x: u32,
        logical_y: u32,
        depth: u32,
        refresh_hz: u32,
        front_end_x: u32,
        front_end_y: u32,
        scaling_type: u32,
        timing_formula: u32,
        back_end_x: u32,
        back_end_y: u32,
        is_interlaced: u32,
        requested_refresh: f32,
        actual_refresh: f32,
        horizontal_front_porch: u32,
        horizontal_total: u32,
        horizontal_sync_width: u32,
        horizontal_negative_polarity: u32,
        vertical_front_porch: u32,
        vertical_total: u32,
        vertical_sync_width: u32,
        vertical_negative_polarity: u32,
        reserved: u32,
        actual_pixel_clock: f32,
        is_cea_timing: u32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct NvCplDisplayAddress {
        gpu_index: u32,
        display_index: u32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    struct NvCplUnsupportedResolution {
        tv_format: u32,
        horizontal: u32,
        vertical: u32,
        refresh_hz: u32,
        depth: u32,
        reserved: u32,
        flags: u32,
    }

    #[cfg(test)]
    type GetTimingFn = unsafe extern "C" fn(u32, *mut NvTimingInput, *mut NvTiming) -> i32;
    type EnumCustomDisplayFn = unsafe extern "C" fn(u32, u32, *mut NvCustomDisplay) -> i32;
    type NvCplApiInitFn = unsafe extern "C" fn(u32, *mut c_void) -> i32;
    type NvCplApiCtCalcFn =
        unsafe extern "C" fn(*mut NvCplDisplayAddress, *mut NvCplCustomTiming) -> i32;
    type NvCplApiCtTestFn =
        unsafe extern "C" fn(*mut NvCplDisplayAddress, u32, *mut NvCplCustomTiming) -> i32;
    type NvCplApiCtDeleteFn =
        unsafe extern "C" fn(*mut NvCplDisplayAddress, u32, *mut NvCplCustomTiming) -> i32;
    type NvCplApiAddUnsupportedResolutionFn =
        unsafe extern "C" fn(*mut NvCplDisplayAddress, *mut NvCplUnsupportedResolution) -> i32;
    type NvCplApiCacheOperationFn = unsafe extern "C" fn() -> i32;
    type NvCplApiCloseFn = unsafe extern "C" fn() -> i32;

    struct NvCplModule(HMODULE);

    impl Drop for NvCplModule {
        fn drop(&mut self) {
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }

    struct NvCplSession {
        _module: NvCplModule,
        calc: NvCplApiCtCalcFn,
        test: NvCplApiCtTestFn,
        delete: NvCplApiCtDeleteFn,
        add_unsupported_resolution: NvCplApiAddUnsupportedResolutionFn,
        flush_unsupported_resolutions: NvCplApiCacheOperationFn,
        refresh_unsupported_resolutions: NvCplApiCacheOperationFn,
        close: NvCplApiCloseFn,
    }

    impl NvCplSession {
        fn open() -> Result<Self> {
            unsafe {
                let program_files = std::env::var_os("ProgramFiles")
                    .ok_or_else(|| anyhow::anyhow!("ProgramFiles 环境变量不存在"))?;
                let dll_path = std::path::PathBuf::from(program_files)
                    .join("NVIDIA Corporation")
                    .join("NVIDIA App")
                    .join("NvCpl")
                    .join("nvcpl.dll");
                let wide_path = dll_path
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect::<Vec<_>>();
                let module = NvCplModule(
                    LoadLibraryExW(
                        PCWSTR(wide_path.as_ptr()),
                        None,
                        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                    .map_err(|error| {
                        anyhow::anyhow!("加载 {} 失败: {error}", dll_path.display())
                    })?,
                );

                let init: NvCplApiInitFn =
                    load_nvcpl_fn(module.0, s!("NvCplApiInit"), "NvCplApiInit")?;
                let calc: NvCplApiCtCalcFn =
                    load_nvcpl_fn(module.0, s!("NvCplApiCTCalc"), "NvCplApiCTCalc")?;
                let test: NvCplApiCtTestFn =
                    load_nvcpl_fn(module.0, s!("NvCplApiCTTest"), "NvCplApiCTTest")?;
                let delete: NvCplApiCtDeleteFn =
                    load_nvcpl_fn(module.0, s!("NvCplApiCTDelete"), "NvCplApiCTDelete")?;
                let add_unsupported_resolution: NvCplApiAddUnsupportedResolutionFn = load_nvcpl_fn(
                    module.0,
                    s!("NvCplApiAddUnsupportedResolutionToCache"),
                    "NvCplApiAddUnsupportedResolutionToCache",
                )?;
                let flush_unsupported_resolutions: NvCplApiCacheOperationFn = load_nvcpl_fn(
                    module.0,
                    s!("NvCplApiFlushUnsupportedResolutionCacheToStorage"),
                    "NvCplApiFlushUnsupportedResolutionCacheToStorage",
                )?;
                let refresh_unsupported_resolutions: NvCplApiCacheOperationFn = load_nvcpl_fn(
                    module.0,
                    s!("NvCplApiRefreshPersistedUnsupportedResolutionsCache"),
                    "NvCplApiRefreshPersistedUnsupportedResolutionsCache",
                )?;
                let close: NvCplApiCloseFn =
                    load_nvcpl_fn(module.0, s!("NvCplApiClose"), "NvCplApiClose")?;

                check_nvcpl(init(0, std::ptr::null_mut()), "NvCplApiInit")?;
                Ok(Self {
                    _module: module,
                    calc,
                    test,
                    delete,
                    add_unsupported_resolution,
                    flush_unsupported_resolutions,
                    refresh_unsupported_resolutions,
                    close,
                })
            }
        }

        fn calculate(&self, spec: CustomResolutionSpec) -> Result<NvCplCustomTiming> {
            let mut address = primary_nvcpl_address();
            let mut timing = nvcpl_timing_request(spec)?;
            let status = unsafe { (self.calc)(&mut address, &mut timing) };
            if status != NVCPL_OK {
                let refresh_hz =
                    spec.refresh_rate.numerator as f64 / spec.refresh_rate.denominator as f64;
                bail!(
                    "NvCplApiCTCalc(AUTO, {}x{}@{refresh_hz:.6}Hz) 返回错误码 {status}；NVIDIA 驱动/显示器未接受该刷新率，未写入或修改 custom mode",
                    spec.width,
                    spec.height
                );
            }
            validate_nvcpl_timing(spec, &timing)?;
            Ok(timing)
        }

        fn save(&self, timing: &mut NvCplCustomTiming) -> Result<()> {
            let mut address = primary_nvcpl_address();
            unsafe {
                check_nvcpl(
                    (self.test)(&mut address, NVCPL_CT_SET, timing),
                    "NvCplApiCTTest(Set)",
                )?;
                let save_status = (self.test)(&mut address, NVCPL_CT_SAVE, timing);
                if save_status != NVCPL_OK {
                    let revert_status = (self.test)(&mut address, NVCPL_CT_REVERT, timing);
                    return if revert_status == NVCPL_OK {
                        Err(anyhow::anyhow!(
                            "NvCplApiCTTest(Save) 返回错误码 {save_status}；Set 已撤销"
                        ))
                    } else {
                        bail!(
                            "NvCplApiCTTest(Save) 返回错误码 {save_status}；NvCplApiCTTest(Revert) 也返回错误码 {revert_status}"
                        )
                    };
                }
            }
            Ok(())
        }

        fn publish(&self, resolution: &mut NvCplUnsupportedResolution) -> Result<()> {
            let mut address = primary_nvcpl_address();
            unsafe {
                check_nvcpl(
                    (self.add_unsupported_resolution)(&mut address, resolution),
                    "NvCplApiAddUnsupportedResolutionToCache",
                )?;
                check_nvcpl(
                    (self.flush_unsupported_resolutions)(),
                    "NvCplApiFlushUnsupportedResolutionCacheToStorage",
                )?;
                check_nvcpl(
                    (self.refresh_unsupported_resolutions)(),
                    "NvCplApiRefreshPersistedUnsupportedResolutionsCache",
                )
            }
        }

        fn delete(&self, timing: &mut NvCplCustomTiming) -> Result<()> {
            let mut address = primary_nvcpl_address();
            unsafe {
                check_nvcpl(
                    (self.delete)(&mut address, NVCPL_CT_DELETE, timing),
                    "NvCplApiCTDelete",
                )
            }
        }
    }

    impl Drop for NvCplSession {
        fn drop(&mut self) {
            unsafe {
                let status = (self.close)();
                if status != NVCPL_OK {
                    log::warn!("NvCplApiClose 返回错误码 {status}");
                }
            }
        }
    }

    unsafe fn load_nvcpl_fn<T>(module: HMODULE, name: PCSTR, symbol: &str) -> Result<T> {
        let proc = GetProcAddress(module, name)
            .ok_or_else(|| anyhow::anyhow!("nvcpl.dll 缺少 {symbol}"))?;
        Ok(std::mem::transmute_copy(&proc))
    }

    pub(super) fn enumerate_custom_modes(display_id: u32) -> Result<Vec<CustomModeFingerprint>> {
        unsafe {
            let api = NvApi::load()?;
            let modes = enumerate_raw(&api, display_id)?;
            Ok(modes.iter().map(fingerprint).collect())
        }
    }

    pub(super) fn prepare_custom_mode(
        display_id: u32,
        spec: CustomResolutionSpec,
    ) -> Result<CustomModeFingerprint> {
        unsafe {
            let nvcpl = NvCplSession::open()?;
            let timing = nvcpl.calculate(spec)?;
            let expected = fingerprint_from_nvcpl(spec, &timing)?;
            let api = NvApi::load()?;
            let existing = enumerate_raw(&api, display_id)?;
            if existing
                .iter()
                .any(|mode| same_requested_mode(&expected, &fingerprint(mode)))
            {
                bail!(
                    "NVIDIA display ID {display_id:#010x} 已存在相同分辨率和刷新率的 custom mode，拒绝把用户模式标记为本事务所有"
                );
            }
            Ok(expected)
        }
    }

    pub(super) fn create_and_apply_prepared_custom_mode(
        display_id: u32,
        spec: CustomResolutionSpec,
        expected: &CustomModeFingerprint,
    ) -> Result<CustomModeFingerprint> {
        unsafe {
            let nvcpl = NvCplSession::open()?;
            let mut timing = nvcpl.calculate(spec)?;
            let actual = fingerprint_from_nvcpl(spec, &timing)?;
            if actual != *expected {
                bail!(
                    "准备阶段与保存阶段生成的 NVIDIA App custom timing 不一致，拒绝提交（expected={expected:?}, actual={actual:?}）"
                );
            }

            let api = NvApi::load()?;
            let existing = enumerate_raw(&api, display_id)?;
            if existing
                .iter()
                .any(|mode| same_requested_mode(expected, &fingerprint(mode)))
            {
                bail!("应用前发现预期 custom mode 已存在，拒绝覆盖或接管用户/并发创建的模式");
            }

            nvcpl.save(&mut timing)?;
            let mut resolution = unsupported_resolution_from_timing(&timing);
            if let Err(error) = nvcpl.publish(&mut resolution) {
                let cleanup = nvcpl.delete(&mut timing);
                return match cleanup {
                    Ok(()) => Err(error)
                        .context("custom timing 已保存但逻辑分辨率发布失败；保存项已删除"),
                    Err(cleanup_error) => bail!(
                        "custom timing 已保存但逻辑分辨率发布失败: {error:#}；删除保存项也失败: {cleanup_error:#}"
                    ),
                };
            }

            let saved_modes = match enumerate_raw(&api, display_id) {
                Ok(modes) => modes,
                Err(error) => {
                    let cleanup = nvcpl.delete(&mut timing);
                    return match cleanup {
                        Ok(()) => Err(error)
                            .context("custom mode 保存后重新枚举失败；保存项已删除"),
                        Err(cleanup_error) => bail!(
                            "custom mode 保存后重新枚举失败: {error:#}；清理也失败: {cleanup_error:#}"
                        ),
                    };
                }
            };
            let added_indices = added_mode_indices(&existing, &saved_modes);
            let matching_indices = added_indices
                .iter()
                .copied()
                .filter(|index| same_requested_mode(expected, &fingerprint(&saved_modes[*index])))
                .collect::<Vec<_>>();
            let saved_index = match matching_indices.as_slice() {
                [index] => *index,
                _ => {
                    bail!(
                        "custom mode 保存后枚举到 {} 个新增项，其中 {} 个匹配请求；没有取得唯一新增项的所有权，未执行删除",
                        added_indices.len(),
                        matching_indices.len()
                    );
                }
            };

            Ok(fingerprint(&saved_modes[saved_index]))
        }
    }

    pub(super) fn publish_existing_custom_mode(fingerprint: &CustomModeFingerprint) -> Result<()> {
        let nvcpl = NvCplSession::open()?;
        let mut resolution = unsupported_resolution_from_fingerprint(fingerprint)?;
        nvcpl.publish(&mut resolution)
    }

    pub(super) fn delete_custom_mode(
        display_id: u32,
        expected: &CustomModeFingerprint,
    ) -> Result<()> {
        if !delete_custom_mode_if_present(display_id, expected)? {
            bail!("要删除的 custom mode 不存在，未执行任何删除");
        }
        Ok(())
    }

    pub(super) fn delete_custom_mode_if_present(
        display_id: u32,
        expected: &CustomModeFingerprint,
    ) -> Result<bool> {
        unsafe {
            let api = NvApi::load()?;
            let modes = enumerate_raw(&api, display_id)?;
            let indices = modes
                .iter()
                .enumerate()
                .filter_map(|(index, mode)| (fingerprint(mode) == *expected).then_some(index))
                .collect::<Vec<_>>();
            let index = match indices.as_slice() {
                [] => return Ok(false),
                [index] => *index,
                _ => bail!(
                    "删除 custom mode 最多允许精确匹配 1 项，实际匹配 {} 项；拒绝删除",
                    indices.len()
                ),
            };

            let nvcpl = NvCplSession::open()?;
            let mut timing = nvcpl_timing_from_fingerprint(&fingerprint(&modes[index]))?;
            nvcpl.delete(&mut timing)?;

            let remaining = enumerate_raw(&api, display_id)?
                .iter()
                .filter(|mode| fingerprint(mode) == *expected)
                .count();
            if remaining != 0 {
                bail!("NvAPI 报告删除成功，但重新枚举仍有 {remaining} 个匹配 custom mode");
            }
            Ok(true)
        }
    }

    fn primary_nvcpl_address() -> NvCplDisplayAddress {
        NvCplDisplayAddress {
            gpu_index: 0,
            display_index: 0,
        }
    }

    fn check_nvcpl(status: i32, operation: &str) -> Result<()> {
        if status == NVCPL_OK {
            Ok(())
        } else {
            bail!("{operation} 返回错误码 {status}")
        }
    }

    fn rounded_refresh_rate(spec: CustomResolutionSpec) -> Result<u32> {
        let numerator = u64::from(spec.refresh_rate.numerator);
        let denominator = u64::from(spec.refresh_rate.denominator);
        let rounded = (numerator + denominator / 2) / denominator;
        u32::try_from(rounded).context("custom mode 刷新率超出 u32")
    }

    fn nvcpl_timing_request(spec: CustomResolutionSpec) -> Result<NvCplCustomTiming> {
        Ok(NvCplCustomTiming {
            size: std::mem::size_of::<NvCplCustomTiming>() as u32,
            logical_x: spec.width,
            logical_y: spec.height,
            depth: spec.depth,
            refresh_hz: rounded_refresh_rate(spec)?,
            requested_refresh: spec.refresh_rate.numerator as f32
                / spec.refresh_rate.denominator as f32,
            // NVIDIA 驱动只持久化通过 AUTO policy 完成硬件测试的 timing。
            timing_formula: NVCPL_TIMING_FORMULA_AUTO,
            ..Default::default()
        })
    }

    fn validate_nvcpl_timing(spec: CustomResolutionSpec, timing: &NvCplCustomTiming) -> Result<()> {
        anyhow::ensure!(
            timing.size as usize == std::mem::size_of::<NvCplCustomTiming>(),
            "NvCplApiCTCalc 返回无效结构大小 {}",
            timing.size
        );
        anyhow::ensure!(
            (timing.logical_x, timing.logical_y, timing.depth)
                == (spec.width, spec.height, spec.depth),
            "NvCplApiCTCalc 改变了逻辑模式: requested={}x{} {}bpp, actual={}x{} {}bpp",
            spec.width,
            spec.height,
            spec.depth,
            timing.logical_x,
            timing.logical_y,
            timing.depth
        );
        anyhow::ensure!(
            (timing.front_end_x, timing.front_end_y) == (spec.width, spec.height),
            "NvCplApiCTCalc 返回无效前端尺寸 {}x{}，请求为 {}x{}",
            timing.front_end_x,
            timing.front_end_y,
            spec.width,
            spec.height
        );
        anyhow::ensure!(
            timing.back_end_x > 0 && timing.back_end_y > 0,
            "NvCplApiCTCalc 返回无效后端尺寸 {}x{}",
            timing.back_end_x,
            timing.back_end_y
        );
        anyhow::ensure!(
            timing.horizontal_total >= timing.back_end_x
                && timing.vertical_total >= timing.back_end_y,
            "NvCplApiCTCalc 返回无效 timing: backend={}x{}, total={}x{}",
            timing.back_end_x,
            timing.back_end_y,
            timing.horizontal_total,
            timing.vertical_total
        );
        anyhow::ensure!(
            timing.actual_refresh.is_finite() && timing.actual_refresh > 0.0,
            "NvCplApiCTCalc 返回无效实际刷新率 {}",
            timing.actual_refresh
        );
        anyhow::ensure!(
            timing.actual_pixel_clock.is_finite() && timing.actual_pixel_clock > 0.0,
            "NvCplApiCTCalc 返回无效像素时钟 {}",
            timing.actual_pixel_clock
        );
        Ok(())
    }

    fn fingerprint_from_nvcpl(
        spec: CustomResolutionSpec,
        timing: &NvCplCustomTiming,
    ) -> Result<CustomModeFingerprint> {
        let h_visible = u16::try_from(timing.back_end_x)
            .context("NVIDIA App custom timing 后端宽度超出 u16")?;
        let v_visible = u16::try_from(timing.back_end_y)
            .context("NVIDIA App custom timing 后端高度超出 u16")?;
        let h_front_porch = u16::try_from(timing.horizontal_front_porch)
            .context("NVIDIA App custom timing 水平前沿超出 u16")?;
        let h_sync_width = u16::try_from(timing.horizontal_sync_width)
            .context("NVIDIA App custom timing 水平同步宽度超出 u16")?;
        let h_total = u16::try_from(timing.horizontal_total)
            .context("NVIDIA App custom timing 水平总宽度超出 u16")?;
        let v_front_porch = u16::try_from(timing.vertical_front_porch)
            .context("NVIDIA App custom timing 垂直前沿超出 u16")?;
        let v_sync_width = u16::try_from(timing.vertical_sync_width)
            .context("NVIDIA App custom timing 垂直同步宽度超出 u16")?;
        let v_total = u16::try_from(timing.vertical_total)
            .context("NVIDIA App custom timing 垂直总高度超出 u16")?;
        let interlaced = u16::try_from(timing.is_interlaced)
            .context("NVIDIA App custom timing 隔行标记超出 u16")?;
        let logical_refresh_hz =
            u16::try_from(timing.refresh_hz).context("NVIDIA App custom timing 刷新率超出 u16")?;
        let h_sync_polarity = u8::try_from(timing.horizontal_negative_polarity)
            .context("NVIDIA App custom timing 水平同步极性超出 u8")?;
        let v_sync_polarity = u8::try_from(timing.vertical_negative_polarity)
            .context("NVIDIA App custom timing 垂直同步极性超出 u8")?;
        let physical_refresh_millihz = (timing.actual_refresh * 1000.0).round() as u32;
        let pixel_clock_10khz = (timing.actual_pixel_clock * 100.0).round() as u32;

        Ok(CustomModeFingerprint {
            width: spec.width,
            height: spec.height,
            depth: spec.depth,
            color_format: 0,
            src_x_bits: 0.0f32.to_bits(),
            src_y_bits: 0.0f32.to_bits(),
            src_width_bits: 1.0f32.to_bits(),
            src_height_bits: 1.0f32.to_bits(),
            x_ratio_bits: 1.0f32.to_bits(),
            y_ratio_bits: 1.0f32.to_bits(),
            h_visible,
            h_border: 0,
            h_front_porch,
            h_sync_width,
            h_total,
            h_sync_polarity,
            v_visible,
            v_border: 0,
            v_front_porch,
            v_sync_width,
            v_total,
            v_sync_polarity,
            interlaced,
            pixel_clock_10khz,
            timing_flags: 0,
            logical_refresh_hz,
            physical_refresh_millihz,
            aspect: 0,
            repetition: 1,
            timing_status: 0,
            timing_name: String::new(),
            hw_mode_set_only: false,
        })
    }

    fn unsupported_resolution_from_timing(
        timing: &NvCplCustomTiming,
    ) -> NvCplUnsupportedResolution {
        NvCplUnsupportedResolution {
            tv_format: 0,
            horizontal: timing.logical_x,
            vertical: timing.logical_y,
            refresh_hz: timing.refresh_hz,
            depth: timing.depth,
            reserved: 0,
            flags: NVCPL_CUSTOM_RESOLUTION_FLAG | u32::from(timing.is_interlaced != 0),
        }
    }

    fn unsupported_resolution_from_fingerprint(
        mode: &CustomModeFingerprint,
    ) -> Result<NvCplUnsupportedResolution> {
        anyhow::ensure!(
            mode.width > 0 && mode.height > 0,
            "custom mode 逻辑尺寸无效"
        );
        anyhow::ensure!(
            mode.logical_refresh_hz > 0,
            "custom mode 逻辑刷新率无效，拒绝发布"
        );
        Ok(NvCplUnsupportedResolution {
            tv_format: 0,
            horizontal: mode.width,
            vertical: mode.height,
            refresh_hz: u32::from(mode.logical_refresh_hz),
            depth: mode.depth,
            reserved: 0,
            flags: NVCPL_CUSTOM_RESOLUTION_FLAG | u32::from(mode.interlaced != 0),
        })
    }

    fn nvcpl_timing_from_fingerprint(mode: &CustomModeFingerprint) -> Result<NvCplCustomTiming> {
        anyhow::ensure!(
            mode.width > 0 && mode.height > 0,
            "custom mode 逻辑尺寸无效"
        );
        anyhow::ensure!(
            mode.logical_refresh_hz > 0 && mode.physical_refresh_millihz > 0,
            "custom mode 刷新率无效，拒绝删除"
        );
        Ok(NvCplCustomTiming {
            size: std::mem::size_of::<NvCplCustomTiming>() as u32,
            logical_x: mode.width,
            logical_y: mode.height,
            depth: mode.depth,
            refresh_hz: u32::from(mode.logical_refresh_hz),
            front_end_x: mode.width,
            front_end_y: mode.height,
            scaling_type: 0,
            timing_formula: 0,
            back_end_x: u32::from(mode.h_visible),
            back_end_y: u32::from(mode.v_visible),
            is_interlaced: u32::from(mode.interlaced),
            requested_refresh: mode.physical_refresh_millihz as f32 / 1000.0,
            actual_refresh: mode.physical_refresh_millihz as f32 / 1000.0,
            horizontal_front_porch: u32::from(mode.h_front_porch),
            horizontal_total: u32::from(mode.h_total),
            horizontal_sync_width: u32::from(mode.h_sync_width),
            horizontal_negative_polarity: u32::from(mode.h_sync_polarity),
            vertical_front_porch: u32::from(mode.v_front_porch),
            vertical_total: u32::from(mode.v_total),
            vertical_sync_width: u32::from(mode.v_sync_width),
            vertical_negative_polarity: u32::from(mode.v_sync_polarity),
            reserved: 0,
            actual_pixel_clock: mode.pixel_clock_10khz as f32 / 100.0,
            is_cea_timing: 0,
        })
    }

    #[cfg(test)]
    unsafe fn build_custom_display(
        api: &NvApi,
        display_id: u32,
        spec: CustomResolutionSpec,
    ) -> Result<NvCustomDisplay> {
        let get_timing: GetTimingFn =
            std::mem::transmute(api.query_raw(GET_TIMING_ID, "NvAPI_DISP_GetTiming")?);
        let mut timing_input = timing_input_for_spec(spec);
        let mut timing = NvTiming::default();
        let status = get_timing(display_id, &mut timing_input, &mut timing);
        if status != NVAPI_OK {
            bail!(
                "NvAPI_DISP_GetTiming(display={display_id:#010x}, {}x{}@{:.6}) 返回错误码 {status}",
                spec.width,
                spec.height,
                timing_input.refresh_rate
            );
        }
        validate_calculated_timing(spec, &timing)?;

        Ok(NvCustomDisplay {
            version: make_version::<NvCustomDisplay>(1),
            width: spec.width,
            height: spec.height,
            depth: spec.depth,
            color_format: 0, // NV_FORMAT_UNKNOWN：由驱动选择与当前链路一致的格式。
            source_partition: NvViewportF {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            x_ratio: 1.0,
            y_ratio: 1.0,
            timing,
            flags: 0,
        })
    }

    #[cfg(test)]
    fn validate_calculated_timing(spec: CustomResolutionSpec, timing: &NvTiming) -> Result<()> {
        // NV_CUSTOM_DISPLAY.width/height are the source surface dimensions. NV_TIMING describes
        // the separately programmed scanout timing and CVT may align its visible width.
        anyhow::ensure!(
            timing.h_visible > 0 && timing.v_visible > 0,
            "NvAPI_DISP_GetTiming 为源模式 {}x{} 返回无效可见尺寸 {}x{}",
            spec.width,
            spec.height,
            timing.h_visible,
            timing.v_visible
        );
        anyhow::ensure!(
            timing.h_total >= timing.h_visible,
            "NvAPI_DISP_GetTiming 返回无效水平 timing: total {} 小于 visible {}",
            timing.h_total,
            timing.h_visible
        );
        anyhow::ensure!(
            timing.v_total >= timing.v_visible,
            "NvAPI_DISP_GetTiming 返回无效垂直 timing: total {} 小于 visible {}",
            timing.v_total,
            timing.v_visible
        );
        Ok(())
    }

    #[cfg(test)]
    fn timing_input_for_spec(spec: CustomResolutionSpec) -> NvTimingInput {
        let flag = NvTimingFlag {
            scaling: NV_SCALING_GPU_SCALING_TO_CLOSEST,
            ..Default::default()
        };
        NvTimingInput {
            version: make_version::<NvTimingInput>(1),
            width: spec.width,
            height: spec.height,
            refresh_rate: spec.refresh_rate.numerator as f32 / spec.refresh_rate.denominator as f32,
            flag,
            // NVIDIA 官方头文件明确要求当前必须使用 AUTO，其他 override 尚不支持。
            timing_type: NV_TIMING_OVERRIDE_AUTO,
        }
    }

    unsafe fn enumerate_raw(api: &NvApi, display_id: u32) -> Result<Vec<NvCustomDisplay>> {
        let enumerate: EnumCustomDisplayFn = std::mem::transmute(
            api.query_raw(ENUM_CUSTOM_DISPLAY_ID, "NvAPI_DISP_EnumCustomDisplay")?,
        );
        let mut modes = Vec::new();
        for index in 0..MAX_CUSTOM_MODES {
            let mut mode = NvCustomDisplay {
                version: make_version::<NvCustomDisplay>(1),
                ..Default::default()
            };
            let status = enumerate(display_id, index, &mut mode);
            if status == NVAPI_END_ENUMERATION {
                return Ok(modes);
            }
            if status != NVAPI_OK {
                bail!(
                    "NvAPI_DISP_EnumCustomDisplay(display={display_id:#010x}, index={index}) 返回错误码 {status}"
                );
            }
            modes.push(mode);
        }
        bail!("custom mode 数量达到安全上限 {MAX_CUSTOM_MODES}，拒绝继续枚举")
    }

    fn added_mode_indices(before: &[NvCustomDisplay], after: &[NvCustomDisplay]) -> Vec<usize> {
        let before = before.iter().map(fingerprint).collect::<Vec<_>>();
        let after = after.iter().map(fingerprint).collect::<Vec<_>>();
        let mut matched_after = vec![false; after.len()];

        for previous in before {
            if let Some((index, _)) = after
                .iter()
                .enumerate()
                .find(|(index, current)| !matched_after[*index] && **current == previous)
            {
                matched_after[index] = true;
            }
        }

        matched_after
            .iter()
            .enumerate()
            .filter_map(|(index, matched)| (!matched).then_some(index))
            .collect()
    }

    fn fingerprint(mode: &NvCustomDisplay) -> CustomModeFingerprint {
        CustomModeFingerprint {
            width: mode.width,
            height: mode.height,
            depth: mode.depth,
            color_format: mode.color_format,
            src_x_bits: mode.source_partition.x.to_bits(),
            src_y_bits: mode.source_partition.y.to_bits(),
            src_width_bits: mode.source_partition.width.to_bits(),
            src_height_bits: mode.source_partition.height.to_bits(),
            x_ratio_bits: mode.x_ratio.to_bits(),
            y_ratio_bits: mode.y_ratio.to_bits(),
            h_visible: mode.timing.h_visible,
            h_border: mode.timing.h_border,
            h_front_porch: mode.timing.h_front_porch,
            h_sync_width: mode.timing.h_sync_width,
            h_total: mode.timing.h_total,
            h_sync_polarity: mode.timing.h_sync_polarity,
            v_visible: mode.timing.v_visible,
            v_border: mode.timing.v_border,
            v_front_porch: mode.timing.v_front_porch,
            v_sync_width: mode.timing.v_sync_width,
            v_total: mode.timing.v_total,
            v_sync_polarity: mode.timing.v_sync_polarity,
            interlaced: mode.timing.interlaced,
            pixel_clock_10khz: mode.timing.pixel_clock_10khz,
            timing_flags: mode.timing.etc.flag,
            logical_refresh_hz: mode.timing.etc.rr,
            physical_refresh_millihz: mode.timing.etc.rrx1k,
            aspect: mode.timing.etc.aspect,
            repetition: mode.timing.etc.rep,
            timing_status: mode.timing.etc.status,
            timing_name: timing_name(&mode.timing.etc.name),
            hw_mode_set_only: mode.flags & 1 != 0,
        }
    }

    fn timing_name(name: &[u8; 40]) -> String {
        let len = name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(name.len());
        String::from_utf8_lossy(&name[..len]).into_owned()
    }

    fn make_version<T>(version: u32) -> u32 {
        (std::mem::size_of::<T>() as u32) | (version << 16)
    }

    #[cfg(test)]
    mod abi_tests {
        use super::*;

        #[test]
        fn official_nvapi_custom_display_layout_sizes_match() {
            assert_eq!(std::mem::size_of::<NvTimingExt>(), 64);
            assert_eq!(std::mem::size_of::<NvTiming>(), 96);
            assert_eq!(std::mem::size_of::<NvTimingFlag>(), 12);
            assert_eq!(std::mem::align_of::<NvTimingFlag>(), 4);
            assert_eq!(std::mem::offset_of!(NvTimingFlag, format), 4);
            assert_eq!(std::mem::offset_of!(NvTimingFlag, scaling), 8);
            assert_eq!(std::mem::size_of::<NvTimingInput>(), 32);
            assert_eq!(std::mem::align_of::<NvTimingInput>(), 4);
            assert_eq!(std::mem::offset_of!(NvTimingInput, flag), 16);
            assert_eq!(std::mem::offset_of!(NvTimingInput, timing_type), 28);
            assert_eq!(make_version::<NvTimingInput>(1), 0x0001_0020);
            assert_eq!(std::mem::size_of::<NvCustomDisplay>(), 144);
        }

        #[test]
        fn nvidia_app_custom_timing_abi_matches_installed_api() {
            assert_eq!(std::mem::size_of::<NvCplDisplayAddress>(), 8);
            assert_eq!(std::mem::size_of::<NvCplCustomTiming>(), 100);
            assert_eq!(std::mem::offset_of!(NvCplCustomTiming, logical_x), 4);
            assert_eq!(
                std::mem::offset_of!(NvCplCustomTiming, requested_refresh),
                48
            );
            assert_eq!(
                std::mem::offset_of!(NvCplCustomTiming, actual_pixel_clock),
                92
            );
            assert_eq!(std::mem::offset_of!(NvCplCustomTiming, is_cea_timing), 96);
            assert_eq!(std::mem::size_of::<NvCplUnsupportedResolution>(), 28);
            assert_eq!(std::mem::offset_of!(NvCplUnsupportedResolution, flags), 24);
        }

        #[test]
        fn nvidia_app_timing_request_uses_driver_auto_formula() {
            let request = nvcpl_timing_request(spec(1980, 1440)).unwrap();

            assert_eq!((request.logical_x, request.logical_y), (1980, 1440));
            assert_eq!(request.refresh_hz, 240);
            assert_eq!(request.scaling_type, 0);
            assert_eq!(request.timing_formula, NVCPL_TIMING_FORMULA_AUTO);
            assert_eq!((request.front_end_x, request.back_end_x), (0, 0));
        }

        #[test]
        fn unsupported_resolution_cache_uses_logical_not_scanout_width() {
            let timing = NvCplCustomTiming {
                logical_x: 1980,
                logical_y: 1440,
                depth: 32,
                refresh_hz: 240,
                back_end_x: 1984,
                back_end_y: 1440,
                ..Default::default()
            };

            let resolution = unsupported_resolution_from_timing(&timing);

            assert_eq!((resolution.horizontal, resolution.vertical), (1980, 1440));
            assert_eq!(resolution.refresh_hz, 240);
            assert_eq!(resolution.flags, NVCPL_CUSTOM_RESOLUTION_FLAG);
        }

        #[test]
        fn ct_delete_timing_preserves_sync_polarities() {
            let timing = NvCplCustomTiming {
                logical_x: 1980,
                logical_y: 1440,
                depth: 32,
                refresh_hz: 240,
                back_end_x: 1984,
                back_end_y: 1440,
                horizontal_total: 2144,
                vertical_total: 1618,
                horizontal_negative_polarity: 0,
                vertical_negative_polarity: 1,
                actual_refresh: 239.992,
                actual_pixel_clock: 832.530_33,
                ..Default::default()
            };
            let fingerprint = fingerprint_from_nvcpl(spec(1980, 1440), &timing).unwrap();

            let delete_timing = nvcpl_timing_from_fingerprint(&fingerprint).unwrap();

            assert_eq!(delete_timing.horizontal_negative_polarity, 0);
            assert_eq!(delete_timing.vertical_negative_polarity, 1);
        }

        #[test]
        fn legacy_nvapi_probe_request_obeys_auto_only_contract() {
            let input = timing_input_for_spec(CustomResolutionSpec::new(
                1440,
                1080,
                32,
                crate::display_target::RationalRefreshRate {
                    numerator: 240_000,
                    denominator: 1_001,
                },
            ));

            assert_eq!(input.timing_type, NV_TIMING_OVERRIDE_AUTO);
            assert_eq!(input.flag.scaling, NV_SCALING_GPU_SCALING_TO_CLOSEST);
        }

        fn spec(width: u32, height: u32) -> CustomResolutionSpec {
            CustomResolutionSpec::new(
                width,
                height,
                32,
                crate::display_target::RationalRefreshRate {
                    numerator: 240_000,
                    denominator: 1_001,
                },
            )
        }

        fn calculated_timing(
            h_visible: u16,
            v_visible: u16,
            h_total: u16,
            v_total: u16,
        ) -> NvTiming {
            NvTiming {
                h_visible,
                h_total,
                v_visible,
                v_total,
                ..Default::default()
            }
        }

        #[test]
        fn cvt_cell_aligned_timing_is_valid_for_logical_source_width() {
            let timing = calculated_timing(1984, 1440, 2144, 1481);

            validate_calculated_timing(spec(1980, 1440), &timing).unwrap();
        }

        #[test]
        fn calculated_timing_rejects_zero_visible_dimensions() {
            let timing = calculated_timing(0, 1440, 2144, 1481);

            assert!(validate_calculated_timing(spec(1980, 1440), &timing).is_err());
        }

        #[test]
        fn calculated_timing_rejects_total_smaller_than_visible() {
            let timing = calculated_timing(1984, 1440, 1983, 1439);

            assert!(validate_calculated_timing(spec(1984, 1440), &timing).is_err());
        }

        #[test]
        #[ignore = "queries the installed NVIDIA driver timing without creating a custom mode"]
        fn primary_1980_auto_timing_read_only_probe() {
            let target = crate::display_target::probe_active_display_targets()
                .expect("probe active display targets")
                .into_iter()
                .find(|target| target.is_primary && target.target_available)
                .expect("one available primary display target");
            let display_id = *target
                .nvidia_display_id
                .matched()
                .expect("primary display must map to NVIDIA");
            let requested =
                CustomResolutionSpec::new(1980, 1440, target.bits_per_pixel, target.refresh_rate);
            let api = NvApi::load().expect("load NVAPI");
            let custom_display = unsafe {
                build_custom_display(&api, display_id, requested)
                    .expect("calculate 1980x1440 AUTO custom display")
            };

            assert_eq!((custom_display.width, custom_display.height), (1980, 1440));
            eprintln!(
                "source={}x{}, timing={}x{}, total={}x{}",
                custom_display.width,
                custom_display.height,
                custom_display.timing.h_visible,
                custom_display.timing.v_visible,
                custom_display.timing.h_total,
                custom_display.timing.v_total
            );
        }

        #[test]
        #[ignore = "queries NVIDIA timing formulas without creating a custom mode"]
        fn primary_1980_timing_formulas_read_only_probe() {
            const FORMULAS: [(&str, i32); 6] = [
                ("AUTO", 1),
                ("DMT", 3),
                ("DMT_RB", 4),
                ("CVT", 5),
                ("CVT_RB", 6),
                ("GTF", 7),
            ];

            let target = crate::display_target::probe_active_display_targets()
                .expect("probe active display targets")
                .into_iter()
                .find(|target| target.is_primary && target.target_available)
                .expect("one available primary display target");
            let display_id = *target
                .nvidia_display_id
                .matched()
                .expect("primary display must map to NVIDIA");
            let api = NvApi::load().expect("load NVAPI");
            let get_timing: GetTimingFn = unsafe {
                std::mem::transmute(
                    api.query_raw(GET_TIMING_ID, "NvAPI_DISP_GetTiming")
                        .expect("query NvAPI_DISP_GetTiming"),
                )
            };

            for (name, timing_type) in FORMULAS {
                for scaling in [0, NV_SCALING_GPU_SCALING_TO_CLOSEST] {
                    let mut input = NvTimingInput {
                        version: make_version::<NvTimingInput>(1),
                        width: 1980,
                        height: 1440,
                        refresh_rate: target.refresh_rate.numerator as f32
                            / target.refresh_rate.denominator as f32,
                        flag: NvTimingFlag {
                            scaling,
                            ..Default::default()
                        },
                        timing_type,
                    };
                    let mut timing = NvTiming::default();
                    let status = unsafe { get_timing(display_id, &mut input, &mut timing) };
                    eprintln!(
                        "formula={name} scaling={scaling} status={status} visible={}x{} total={}x{} refresh={}mHz name={}",
                        timing.h_visible,
                        timing.v_visible,
                        timing.h_total,
                        timing.v_total,
                        timing.etc.rrx1k,
                        timing_name(&timing.etc.name),
                    );
                }
            }
        }

        #[test]
        #[ignore = "queries NVIDIA App custom timing calculation without creating a mode"]
        fn primary_1980_nvcpl_timing_read_only_probe() {
            use std::ffi::c_void;
            use std::os::windows::ffi::OsStrExt;
            use windows::core::{s, PCWSTR};
            use windows::Win32::Foundation::FreeLibrary;
            use windows::Win32::System::LibraryLoader::{
                GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            };

            #[repr(C)]
            #[derive(Debug, Default)]
            struct NvCplDisplayAddress {
                gpu_index: u32,
                display_index: u32,
            }

            #[repr(C)]
            #[derive(Debug, Default)]
            struct NvCplCustomTiming {
                size: u32,
                logical_x: u32,
                logical_y: u32,
                depth: u32,
                refresh_hz: u32,
                front_end_x: u32,
                front_end_y: u32,
                scaling_type: u32,
                timing_formula: u32,
                back_end_x: u32,
                back_end_y: u32,
                is_interlaced: u32,
                requested_refresh: f32,
                actual_refresh: f32,
                horizontal_front_porch: u32,
                horizontal_total: u32,
                horizontal_sync_width: u32,
                horizontal_negative_polarity: u32,
                vertical_front_porch: u32,
                vertical_total: u32,
                vertical_sync_width: u32,
                vertical_negative_polarity: u32,
                reserved: u32,
                actual_pixel_clock: f32,
                is_cea_timing: u32,
            }

            type InitFn = unsafe extern "C" fn(u32, *mut c_void) -> i32;
            type CalcFn =
                unsafe extern "C" fn(*mut NvCplDisplayAddress, *mut NvCplCustomTiming) -> i32;
            type CloseFn = unsafe extern "C" fn() -> i32;

            assert_eq!(std::mem::size_of::<NvCplCustomTiming>(), 100);
            let path = std::path::PathBuf::from(std::env::var_os("ProgramFiles").unwrap())
                .join("NVIDIA Corporation")
                .join("NVIDIA App")
                .join("NvCpl")
                .join("nvcpl.dll");
            let wide_path = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<_>>();

            unsafe {
                let module = LoadLibraryExW(
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .expect("load nvcpl.dll");
                let init: InitFn = std::mem::transmute(
                    GetProcAddress(module, s!("NvCplApiInit")).expect("NvCplApiInit"),
                );
                let calc: CalcFn = std::mem::transmute(
                    GetProcAddress(module, s!("NvCplApiCTCalc")).expect("NvCplApiCTCalc"),
                );
                let close: CloseFn = std::mem::transmute(
                    GetProcAddress(module, s!("NvCplApiClose")).expect("NvCplApiClose"),
                );

                let init_status = init(0, std::ptr::null_mut());
                let mut address = NvCplDisplayAddress::default();
                let mut timing = NvCplCustomTiming {
                    size: std::mem::size_of::<NvCplCustomTiming>() as u32,
                    logical_x: 1980,
                    logical_y: 1440,
                    depth: 32,
                    refresh_hz: 240,
                    requested_refresh: 239.992,
                    ..Default::default()
                };
                let calc_status = if init_status == 0 {
                    calc(&mut address, &mut timing)
                } else {
                    init_status
                };
                eprintln!("init={init_status} calc={calc_status} timing={timing:#?}");

                if init_status == 0 {
                    let _ = close();
                }
                let _ = FreeLibrary(module);
                assert_eq!(init_status, 0);
                assert_eq!(calc_status, 0);
            }
        }

        fn raw_mode(width: u32, height: u32, refresh_millihz: u32) -> NvCustomDisplay {
            let mut mode = NvCustomDisplay {
                version: make_version::<NvCustomDisplay>(1),
                width,
                height,
                depth: 32,
                x_ratio: 1.0,
                y_ratio: 1.0,
                ..Default::default()
            };
            mode.timing.h_visible = width as u16;
            mode.timing.v_visible = height as u16;
            mode.timing.etc.rr = (refresh_millihz / 1000) as u16;
            mode.timing.etc.rrx1k = refresh_millihz;
            mode
        }

        #[test]
        fn catalog_delta_identifies_only_the_new_driver_mode() {
            let existing = raw_mode(1280, 960, 240_000);
            let saved = raw_mode(1440, 1080, 239_992);

            assert_eq!(
                added_mode_indices(std::slice::from_ref(&existing), &[existing, saved]),
                vec![1]
            );
        }

        #[test]
        fn catalog_delta_preserves_duplicate_multiplicity() {
            let existing = raw_mode(1280, 960, 240_000);

            assert_eq!(
                added_mode_indices(&[existing, existing], &[existing, existing, existing]),
                vec![2]
            );
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{CustomModeFingerprint, CustomResolutionSpec};
    use anyhow::{bail, Result};

    pub(super) fn enumerate_custom_modes(_display_id: u32) -> Result<Vec<CustomModeFingerprint>> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn prepare_custom_mode(
        _display_id: u32,
        _spec: CustomResolutionSpec,
    ) -> Result<CustomModeFingerprint> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn create_and_apply_prepared_custom_mode(
        _display_id: u32,
        _spec: CustomResolutionSpec,
        _expected: &CustomModeFingerprint,
    ) -> Result<CustomModeFingerprint> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn publish_existing_custom_mode(_fingerprint: &CustomModeFingerprint) -> Result<()> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn delete_custom_mode(
        _display_id: u32,
        _fingerprint: &CustomModeFingerprint,
    ) -> Result<()> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn delete_custom_mode_if_present(
        _display_id: u32,
        _fingerprint: &CustomModeFingerprint,
    ) -> Result<bool> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_fingerprint() -> CustomModeFingerprint {
        CustomModeFingerprint {
            width: 1440,
            height: 1080,
            depth: 32,
            color_format: 0,
            src_x_bits: 0,
            src_y_bits: 0,
            src_width_bits: 1.0f32.to_bits(),
            src_height_bits: 1.0f32.to_bits(),
            x_ratio_bits: 1.0f32.to_bits(),
            y_ratio_bits: 1.0f32.to_bits(),
            h_visible: 1440,
            h_border: 0,
            h_front_porch: 48,
            h_sync_width: 32,
            h_total: 1600,
            h_sync_polarity: 0,
            v_visible: 1080,
            v_border: 0,
            v_front_porch: 3,
            v_sync_width: 4,
            v_total: 1215,
            v_sync_polarity: 1,
            interlaced: 0,
            pixel_clock_10khz: 46_656,
            timing_flags: 0,
            logical_refresh_hz: 240,
            physical_refresh_millihz: 240_000,
            aspect: 0,
            repetition: 1,
            timing_status: 1792,
            timing_name: "CVT-RB:1440x1080x240.000Hz".to_string(),
            hw_mode_set_only: false,
        }
    }

    #[test]
    fn driver_normalized_fingerprint_still_matches_request() {
        let expected = sample_fingerprint();
        let mut actual = expected.clone();
        actual.color_format = 21;
        actual.src_width_bits = 0;
        actual.src_height_bits = 0;
        actual.v_total = 1214;
        actual.pixel_clock_10khz = 46_616;
        actual.physical_refresh_millihz = 239_992;
        actual.timing_status = 1_073_743_616;
        actual.timing_name = "CUST:1440x1080x239.992Hz".to_string();

        assert!(same_requested_mode(&expected, &actual));
    }

    #[test]
    fn materially_different_refresh_does_not_match_request() {
        let expected = sample_fingerprint();
        let mut actual = expected.clone();
        actual.logical_refresh_hz = 239;
        actual.physical_refresh_millihz = 239_000;

        assert!(!same_requested_mode(&expected, &actual));
    }

    #[test]
    fn accepts_fractional_refresh_rate_without_rounding() {
        CustomResolutionSpec::new(
            1440,
            1080,
            32,
            RationalRefreshRate {
                numerator: 240_000,
                denominator: 1_001,
            },
        )
        .validate()
        .unwrap();
    }

    #[test]
    fn rejects_zero_refresh_denominator() {
        let error = CustomResolutionSpec::new(
            1440,
            1080,
            32,
            RationalRefreshRate {
                numerator: 240_000,
                denominator: 0,
            },
        )
        .validate()
        .unwrap_err();
        assert!(error.to_string().contains("分母"));
    }

    #[test]
    fn rejects_dimensions_that_do_not_fit_nv_timing() {
        let error = CustomResolutionSpec::new(
            u16::MAX as u32 + 1,
            1080,
            32,
            RationalRefreshRate {
                numerator: 60_000,
                denominator: 1_001,
            },
        )
        .validate()
        .unwrap_err();
        assert!(error.to_string().contains("u16"));
    }

    #[test]
    fn rejects_unsupported_depth() {
        let error = CustomResolutionSpec::new(
            1440,
            1080,
            24,
            RationalRefreshRate {
                numerator: 60,
                denominator: 1,
            },
        )
        .validate()
        .unwrap_err();
        assert!(error.to_string().contains("depth"));
    }
}
