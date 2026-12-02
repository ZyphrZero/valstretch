//! NVIDIA custom display 管理。
//!
//! 驱动 custom mode 目录始终通过公开 NVAPI 枚举。创建时优先使用 NVIDIA 控制面板的
//! custom timing (CT) 接口；CT 可用时还会把逻辑分辨率发布到 Windows 的
//! unsupported-resolution cache。缺少 `nvcpl.dll` 或完整 CT 能力时，改用公开 NVAPI 的
//! `GetTiming` / `TryCustomDisplay` / `SaveCustomDisplay`，因此 NVIDIA App 不是硬依赖。
//!
//! 公开 NVAPI 没有独立的 Windows cache 发布接口。NVAPI catalog 保存成功但 Windows 尚未
//! 枚举该逻辑模式时，本模块保留驱动 catalog 项并明确引导用户到 NVIDIA Control Panel
//! 测试、保存；不会把 CT 发布能力伪装成可用，也不会删除已经保存的 NVAPI catalog。

use crate::display_target::RationalRefreshRate;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fmt;

/// 要创建的 custom display 源模式。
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

/// NvCplApiCTCalc 拒绝了目标模式。
///
/// 拒绝条件由驱动按显示器 EDID 能力判定：分辨率超出上限或刷新率不可用。实测原生
/// 1080p 屏对高度超过 1080 的自定义模式连 60Hz 也拒绝，因此不得把失败单一归因于
/// 刷新率。UI 层通过 [`Self::i18n_key`] / [`Self::i18n_args`] 提供本地化引导。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CtCalcRejected {
    pub status: i32,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: f64,
}

impl CtCalcRejected {
    pub fn i18n_key(&self) -> &'static str {
        "runtime.driver_modes_create_failed_ctcalc"
    }

    pub fn i18n_args(&self) -> Vec<String> {
        vec![
            self.width.to_string(),
            self.height.to_string(),
            format!("{:.6}", self.refresh_hz),
            self.status.to_string(),
        ]
    }
}

impl fmt::Display for CtCalcRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "NvCplApiCTCalc(AUTO, {}x{}@{:.6}Hz) 返回错误码 {}；\
             NVIDIA 驱动/显示器未接受该模式（分辨率超出 EDID 支持范围或刷新率不可用），\
             未写入或修改 custom mode",
            self.width, self.height, self.refresh_hz, self.status
        )
    }
}

impl std::error::Error for CtCalcRejected {}

/// 创建该模式所使用的驱动后端。
///
/// 这是所有权元数据，不属于 timing fingerprint。调用方必须把它单独持久化；旧记录
/// 无法可靠推断来源时应保持 unknown，删除时只能使用 NVAPI 枚举出的精确 catalog fingerprint，
/// 并明确提示 CT cache 可能残留。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomModeBackend {
    NvApi,
    Ct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCustomMode {
    pub fingerprint: CustomModeFingerprint,
    pub backend: CustomModeBackend,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedCustomMode {
    pub fingerprint: CustomModeFingerprint,
    pub backend: CustomModeBackend,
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

/// 比较驱动目录中的同一 timing。
///
/// backend 不属于 fingerprint，因此该比较不会改变历史稳定 ID。
pub(crate) fn same_catalog_mode(
    left: &CustomModeFingerprint,
    right: &CustomModeFingerprint,
) -> bool {
    left == right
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
) -> Result<PreparedCustomMode> {
    spec.validate()?;
    imp::prepare_custom_mode(display_id, spec)
}

/// 计算并保存一个此前不存在的 custom display。
pub fn create_and_apply_custom_mode(
    display_id: u32,
    spec: CustomResolutionSpec,
) -> Result<CreatedCustomMode> {
    let expected = prepare_custom_mode(display_id, spec)?;
    create_and_apply_prepared_custom_mode(display_id, spec, &expected)
}

/// 保存一个由 [`prepare_custom_mode`] 计算的模式，返回驱动重新枚举出的 fingerprint。
pub fn create_and_apply_prepared_custom_mode(
    display_id: u32,
    spec: CustomResolutionSpec,
    expected: &PreparedCustomMode,
) -> Result<CreatedCustomMode> {
    spec.validate()?;
    imp::create_and_apply_prepared_custom_mode(display_id, spec, expected)
}

/// 精确删除与 fingerprint 匹配的 custom display。
pub fn delete_custom_mode(
    display_id: u32,
    fingerprint: &CustomModeFingerprint,
    backend: CustomModeBackend,
) -> Result<()> {
    imp::delete_custom_mode(display_id, fingerprint, backend)
}

/// 将已存在于 NVIDIA custom timing 目录、但尚未被 Windows 枚举的逻辑模式重新发布。
pub fn publish_existing_custom_mode(
    fingerprint: &CustomModeFingerprint,
    backend: CustomModeBackend,
) -> Result<()> {
    imp::publish_existing_custom_mode(fingerprint, backend)
}

/// 若精确模式存在则删除并返回 `true`；不存在返回 `false`；多个匹配项直接报错。
pub fn delete_custom_mode_if_present(
    display_id: u32,
    fingerprint: &CustomModeFingerprint,
    backend: CustomModeBackend,
) -> Result<bool> {
    imp::delete_custom_mode_if_present(display_id, fingerprint, backend)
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
    use super::{
        same_catalog_mode, same_requested_mode, CreatedCustomMode, CtCalcRejected,
        CustomModeBackend, CustomModeFingerprint, CustomResolutionSpec, PreparedCustomMode,
    };
    use crate::nvapi::{NvApi, OK as NVAPI_OK};
    use crate::nvcpl::NvCplLibrary;
    use anyhow::{bail, Context, Result};
    use std::ffi::c_void;
    use windows::core::s;

    const GET_TIMING_ID: u32 = 0x1751_67E9;
    const ENUM_CUSTOM_DISPLAY_ID: u32 = 0xA207_2D59;
    const TRY_CUSTOM_DISPLAY_ID: u32 = 0x1F7D_B630;
    const DELETE_CUSTOM_DISPLAY_ID: u32 = 0x552E_5B9B;
    const SAVE_CUSTOM_DISPLAY_ID: u32 = 0x4988_2876;
    const REVERT_CUSTOM_DISPLAY_TRIAL_ID: u32 = 0xCBBD_40F0;
    const NVAPI_END_ENUMERATION: i32 = -7;
    const NV_TIMING_OVERRIDE_AUTO: i32 = 1;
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

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct NvTimingFlag {
        interlaced_and_reserved: u32,
        format: u32,
        scaling: u32,
    }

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
    #[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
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
    #[derive(Debug, Clone, Copy, Default, serde::Serialize)]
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

    type GetTimingFn = unsafe extern "C" fn(u32, *mut NvTimingInput, *mut NvTiming) -> i32;
    type EnumCustomDisplayFn = unsafe extern "C" fn(u32, u32, *mut NvCustomDisplay) -> i32;
    type TryCustomDisplayFn = unsafe extern "C" fn(*mut u32, u32, *mut NvCustomDisplay) -> i32;
    type DeleteCustomDisplayFn = unsafe extern "C" fn(*mut u32, u32, *mut NvCustomDisplay) -> i32;
    type SaveCustomDisplayFn = unsafe extern "C" fn(*mut u32, u32, u32, u32) -> i32;
    type RevertCustomDisplayTrialFn = unsafe extern "C" fn(*mut u32, u32) -> i32;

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

    struct NvCplSession {
        _module: NvCplLibrary,
        calc: NvCplApiCtCalcFn,
        test: NvCplApiCtTestFn,
        delete: NvCplApiCtDeleteFn,
        add_unsupported_resolution: NvCplApiAddUnsupportedResolutionFn,
        flush_unsupported_resolutions: NvCplApiCacheOperationFn,
        refresh_unsupported_resolutions: NvCplApiCacheOperationFn,
        close: NvCplApiCloseFn,
    }

    /// 只绑定 Windows unsupported-resolution cache 所需能力。
    ///
    /// 已由 NVAPI 保存的模式不应因为 DLL 缺少 CTCalc/CTTest/CTDelete 而失去 cache 补发能力。
    struct NvCplCacheSession {
        _module: NvCplLibrary,
        add_unsupported_resolution: NvCplApiAddUnsupportedResolutionFn,
        flush_unsupported_resolutions: NvCplApiCacheOperationFn,
        refresh_unsupported_resolutions: NvCplApiCacheOperationFn,
        close: NvCplApiCloseFn,
    }

    impl NvCplCacheSession {
        fn open() -> Result<Self> {
            NvCplLibrary::load_first_usable("NVIDIA Windows 模式缓存发布", |module| unsafe {
                let init: NvCplApiInitFn = module.symbol(s!("NvCplApiInit"), "NvCplApiInit")?;
                let add_unsupported_resolution: NvCplApiAddUnsupportedResolutionFn = module
                    .symbol(
                        s!("NvCplApiAddUnsupportedResolutionToCache"),
                        "NvCplApiAddUnsupportedResolutionToCache",
                    )?;
                let flush_unsupported_resolutions: NvCplApiCacheOperationFn = module.symbol(
                    s!("NvCplApiFlushUnsupportedResolutionCacheToStorage"),
                    "NvCplApiFlushUnsupportedResolutionCacheToStorage",
                )?;
                let refresh_unsupported_resolutions: NvCplApiCacheOperationFn = module.symbol(
                    s!("NvCplApiRefreshPersistedUnsupportedResolutionsCache"),
                    "NvCplApiRefreshPersistedUnsupportedResolutionsCache",
                )?;
                let close: NvCplApiCloseFn = module.symbol(s!("NvCplApiClose"), "NvCplApiClose")?;

                module.check_init(init(0, std::ptr::null_mut()))?;
                Ok(Self {
                    _module: module,
                    add_unsupported_resolution,
                    flush_unsupported_resolutions,
                    refresh_unsupported_resolutions,
                    close,
                })
            })
        }

        fn publish(&self, resolution: &mut NvCplUnsupportedResolution) -> Result<()> {
            let mut address = primary_nvcpl_address();
            unsafe {
                let add_status = (self.add_unsupported_resolution)(&mut address, resolution);
                if add_status != NVCPL_OK {
                    bail!(
                        "NvCplApiAddUnsupportedResolutionToCache 返回错误码 {add_status}；\
                         Windows unsupported-resolution cache 未确认写入"
                    );
                }

                let flush_status = (self.flush_unsupported_resolutions)();
                if flush_status != NVCPL_OK {
                    bail!(
                        "NvCplApiFlushUnsupportedResolutionCacheToStorage 返回错误码 {flush_status}；\
                         Add 已成功，Windows cache 可能已残留，未完成持久化刷新。请在 NVIDIA Control Panel \
                         检查并重新测试保存该模式后重试"
                    );
                }

                let refresh_status = (self.refresh_unsupported_resolutions)();
                if refresh_status != NVCPL_OK {
                    bail!(
                        "NvCplApiRefreshPersistedUnsupportedResolutionsCache 返回错误码 {refresh_status}；\
                         Add/Flush 已成功，Windows cache 可能已残留。请在 NVIDIA Control Panel \
                         检查并重新测试保存该模式后重试"
                    );
                }
                Ok(())
            }
        }
    }

    impl Drop for NvCplCacheSession {
        fn drop(&mut self) {
            unsafe {
                let status = (self.close)();
                if status != NVCPL_OK {
                    log::warn!("NvCplApiClose 返回错误码 {status}");
                }
            }
        }
    }

    impl NvCplSession {
        fn open() -> Result<Self> {
            NvCplLibrary::load_first_usable(
                "NVIDIA custom timing 与 Windows 模式缓存",
                |module| unsafe {
                    let init: NvCplApiInitFn = module.symbol(s!("NvCplApiInit"), "NvCplApiInit")?;
                    let calc: NvCplApiCtCalcFn =
                        module.symbol(s!("NvCplApiCTCalc"), "NvCplApiCTCalc")?;
                    let test: NvCplApiCtTestFn =
                        module.symbol(s!("NvCplApiCTTest"), "NvCplApiCTTest")?;
                    let delete: NvCplApiCtDeleteFn =
                        module.symbol(s!("NvCplApiCTDelete"), "NvCplApiCTDelete")?;
                    let add_unsupported_resolution: NvCplApiAddUnsupportedResolutionFn = module
                        .symbol(
                            s!("NvCplApiAddUnsupportedResolutionToCache"),
                            "NvCplApiAddUnsupportedResolutionToCache",
                        )?;
                    let flush_unsupported_resolutions: NvCplApiCacheOperationFn = module.symbol(
                        s!("NvCplApiFlushUnsupportedResolutionCacheToStorage"),
                        "NvCplApiFlushUnsupportedResolutionCacheToStorage",
                    )?;
                    let refresh_unsupported_resolutions: NvCplApiCacheOperationFn = module.symbol(
                        s!("NvCplApiRefreshPersistedUnsupportedResolutionsCache"),
                        "NvCplApiRefreshPersistedUnsupportedResolutionsCache",
                    )?;
                    let close: NvCplApiCloseFn =
                        module.symbol(s!("NvCplApiClose"), "NvCplApiClose")?;

                    module.check_init(init(0, std::ptr::null_mut()))?;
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
                },
            )
        }

        fn calculate(&self, spec: CustomResolutionSpec) -> Result<NvCplCustomTiming> {
            let mut address = primary_nvcpl_address();
            let mut timing = nvcpl_timing_request(spec)?;
            let status = trace_ct_call(
                "NvCplApiCTCalc",
                &mut address,
                &mut timing,
                |address, timing| unsafe { (self.calc)(address, timing) },
            );
            if status != NVCPL_OK {
                let refresh_hz =
                    spec.refresh_rate.numerator as f64 / spec.refresh_rate.denominator as f64;
                return Err(anyhow::Error::new(CtCalcRejected {
                    status,
                    width: spec.width,
                    height: spec.height,
                    refresh_hz,
                }));
            }
            validate_nvcpl_timing(spec, &timing)?;
            Ok(timing)
        }

        fn save(&self, timing: &mut NvCplCustomTiming) -> Result<()> {
            let mut address = primary_nvcpl_address();
            save_ct_with(timing, |action, operation, timing| {
                trace_ct_call(operation, &mut address, timing, |address, timing| unsafe {
                    (self.test)(address, action, timing)
                })
            })
        }

        fn publish(&self, resolution: &mut NvCplUnsupportedResolution) -> Result<()> {
            let mut address = primary_nvcpl_address();
            unsafe {
                let add_status = (self.add_unsupported_resolution)(&mut address, resolution);
                if add_status != NVCPL_OK {
                    bail!(
                        "NvCplApiAddUnsupportedResolutionToCache 返回错误码 {add_status}；\
                         Windows unsupported-resolution cache 未确认写入"
                    );
                }

                let flush_status = (self.flush_unsupported_resolutions)();
                if flush_status != NVCPL_OK {
                    bail!(
                        "NvCplApiFlushUnsupportedResolutionCacheToStorage 返回错误码 {flush_status}；\
                         Add 已成功，Windows cache 可能已残留，未完成持久化刷新。请在 NVIDIA Control Panel \
                         检查并重新测试保存该模式后重试"
                    );
                }

                let refresh_status = (self.refresh_unsupported_resolutions)();
                if refresh_status != NVCPL_OK {
                    bail!(
                        "NvCplApiRefreshPersistedUnsupportedResolutionsCache 返回错误码 {refresh_status}；\
                         Add/Flush 已成功，Windows cache 可能已残留。请在 NVIDIA Control Panel \
                         检查并重新测试保存该模式后重试"
                    );
                }
                Ok(())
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

    enum PreparedBackend {
        NvApi {
            expected: CustomModeFingerprint,
            before: Vec<NvCustomDisplay>,
        },
        Ct {
            expected: CustomModeFingerprint,
            timing: NvCplCustomTiming,
            before: Vec<NvCustomDisplay>,
        },
    }

    impl PreparedBackend {
        fn expected(&self) -> &CustomModeFingerprint {
            match self {
                Self::NvApi { expected, .. } | Self::Ct { expected, .. } => expected,
            }
        }

        fn backend(&self) -> CustomModeBackend {
            match self {
                Self::NvApi { .. } => CustomModeBackend::NvApi,
                Self::Ct { .. } => CustomModeBackend::Ct,
            }
        }

        fn public(self) -> PreparedCustomMode {
            PreparedCustomMode {
                fingerprint: self.expected().clone(),
                backend: self.backend(),
            }
        }
    }

    struct NvApiSavedModeGuard<'a> {
        api: &'a NvApi,
        display_id: u32,
        mode: *mut NvCustomDisplay,
        armed: bool,
    }

    impl<'a> NvApiSavedModeGuard<'a> {
        fn new(api: &'a NvApi, display_id: u32, mode: &mut NvCustomDisplay) -> Self {
            Self {
                api,
                display_id,
                mode,
                armed: true,
            }
        }

        fn disarm(&mut self) {
            self.armed = false;
        }
    }

    impl Drop for NvApiSavedModeGuard<'_> {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            let cleanup =
                unsafe { delete_raw_with_api(self.api, self.display_id, &mut *self.mode) };
            match cleanup {
                Ok(()) => log::warn!(
                    "已清理保存后校验失败的 NVAPI custom mode（display={:#010x}）",
                    self.display_id
                ),
                Err(error) => log::error!(
                    "保存后校验失败，清理 NVAPI custom mode 也失败（display={:#010x}）: {error:#}；\
                     请在 NVIDIA Control Panel 检查并删除残留模式",
                    self.display_id
                ),
            }
        }
    }

    struct CtSavedModeGuard<'a> {
        session: &'a NvCplSession,
        timing: *mut NvCplCustomTiming,
        armed: bool,
    }

    impl<'a> CtSavedModeGuard<'a> {
        fn new(session: &'a NvCplSession, timing: &mut NvCplCustomTiming) -> Self {
            Self {
                session,
                timing,
                armed: true,
            }
        }

        fn disarm(&mut self) {
            self.armed = false;
        }
    }

    impl Drop for CtSavedModeGuard<'_> {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            let cleanup = unsafe { self.session.delete(&mut *self.timing) };
            match cleanup {
                Ok(()) => log::warn!(
                    "已清理保存后校验失败的 CT custom mode；Windows cache 可能仍有残留"
                ),
                Err(error) => log::error!(
                    "保存后校验失败，清理 CT custom mode 也失败: {error:#}；Windows cache 可能残留，\
                     请在 NVIDIA Control Panel 检查并删除该模式"
                ),
            }
        }
    }

    pub(super) fn enumerate_custom_modes(display_id: u32) -> Result<Vec<CustomModeFingerprint>> {
        unsafe {
            let api = NvApi::load()?;
            Ok(enumerate_raw(&api, display_id)?
                .iter()
                .map(fingerprint)
                .collect())
        }
    }

    pub(super) fn prepare_custom_mode(
        display_id: u32,
        spec: CustomResolutionSpec,
    ) -> Result<PreparedCustomMode> {
        let api = NvApi::load()?;
        Ok(prepare_backend(&api, display_id, spec)?.public())
    }

    pub(super) fn create_and_apply_prepared_custom_mode(
        display_id: u32,
        spec: CustomResolutionSpec,
        expected: &PreparedCustomMode,
    ) -> Result<CreatedCustomMode> {
        unsafe {
            let api = NvApi::load()?;
            let plan = prepare_backend(&api, display_id, spec)?;
            if !same_catalog_mode(plan.expected(), &expected.fingerprint)
                || plan.backend() != expected.backend
            {
                bail!(
                    "准备阶段与应用阶段的 custom mode backend/timing 不一致（expected={expected:?}, actual={:?}）；\
                     请刷新驱动模式后重新创建",
                    plan.expected()
                );
            }

            match plan {
                PreparedBackend::NvApi { expected, before } => {
                    create_nvapi(&api, display_id, spec, expected, before)
                }
                PreparedBackend::Ct {
                    expected,
                    timing,
                    before,
                } => create_ct(&api, display_id, spec, expected, timing, before),
            }
        }
    }

    fn prepare_backend(
        api: &NvApi,
        display_id: u32,
        spec: CustomResolutionSpec,
    ) -> Result<PreparedBackend> {
        unsafe {
            let before = enumerate_raw(api, display_id)?;
            match NvCplSession::open() {
                Ok(ct) => {
                    let timing = ct.calculate(spec)?;
                    let expected = fingerprint_from_nvcpl(spec, &timing)?;
                    ensure_new_request(display_id, &before, &expected)?;
                    log::debug!(
                        "NVIDIA custom mode backend=ct display={display_id:#010x} {}x{}",
                        spec.width,
                        spec.height
                    );
                    Ok(PreparedBackend::Ct {
                        expected,
                        timing,
                        before,
                    })
                }
                Err(error) => {
                    log::warn!(
                        "NVIDIA CT backend unavailable for display {display_id:#010x}: {error:#}; \
                         using public NVAPI custom display backend; Windows cache publication \
                         remains unavailable until the mode is tested/saved in NVIDIA Control Panel"
                    );
                    let custom_display = build_custom_display(api, display_id, spec)?;
                    let expected = fingerprint(&custom_display);
                    ensure_new_request(display_id, &before, &expected)?;
                    log::debug!(
                        "NVIDIA custom mode backend=nvapi display={display_id:#010x} {}x{}",
                        spec.width,
                        spec.height
                    );
                    Ok(PreparedBackend::NvApi { expected, before })
                }
            }
        }
    }

    fn ensure_new_request(
        display_id: u32,
        before: &[NvCustomDisplay],
        expected: &CustomModeFingerprint,
    ) -> Result<()> {
        if before
            .iter()
            .any(|mode| same_requested_mode(expected, &fingerprint(mode)))
        {
            bail!(
                "NVIDIA display ID {display_id:#010x} 已存在相同分辨率和刷新率的 custom mode，\
                 拒绝把用户模式标记为本事务所有"
            );
        }
        Ok(())
    }

    unsafe fn create_nvapi(
        api: &NvApi,
        display_id: u32,
        spec: CustomResolutionSpec,
        expected: CustomModeFingerprint,
        before: Vec<NvCustomDisplay>,
    ) -> Result<CreatedCustomMode> {
        let mut custom_display = build_custom_display(api, display_id, spec)?;
        let actual = fingerprint(&custom_display);
        if !same_catalog_mode(&actual, &expected) {
            bail!("NVAPI 创建 timing 与准备阶段不一致，拒绝提交");
        }

        let try_custom: TryCustomDisplayFn = std::mem::transmute(
            api.query_raw(TRY_CUSTOM_DISPLAY_ID, "NvAPI_DISP_TryCustomDisplay")?,
        );
        // Try 成功后不再查询函数地址，确保所有后续失败都能执行 trial 恢复。
        let save: SaveCustomDisplayFn = std::mem::transmute(
            api.query_raw(SAVE_CUSTOM_DISPLAY_ID, "NvAPI_DISP_SaveCustomDisplay")?,
        );
        let revert: RevertCustomDisplayTrialFn = std::mem::transmute(api.query_raw(
            REVERT_CUSTOM_DISPLAY_TRIAL_ID,
            "NvAPI_DISP_RevertCustomDisplayTrial",
        )?);
        let mut mutable_display_id = display_id;
        let try_status = try_custom(&mut mutable_display_id, 1, &mut custom_display);
        if try_status != NVAPI_OK {
            bail!(
                "NvAPI_DISP_TryCustomDisplay(display={display_id:#010x}, {}x{}) 返回错误码 {try_status}；\
                 请在 NVIDIA Control Panel 中测试该分辨率和刷新率后重试",
                spec.width,
                spec.height
            );
        }

        let save_status = save(&mut mutable_display_id, 1, 1, 1);
        let revert_result = revert_trial(&revert, display_id);
        if save_status != NVAPI_OK {
            bail!(
                "NvAPI_DISP_SaveCustomDisplay 返回错误码 {save_status}；trial 恢复结果: {}；\
                 未自动删除可能已写入的 catalog。请在 NVIDIA Control Panel 检查并删除可能残留的 {}x{} 模式后重试",
                result_summary(&revert_result),
                spec.width,
                spec.height
            );
        }
        let mut saved_mode_guard = NvApiSavedModeGuard::new(api, display_id, &mut custom_display);
        if let Err(error) = revert_result {
            bail!(
                "NvAPI custom mode 已保存，但 NvAPI_DISP_RevertCustomDisplayTrial 失败: {error:#}；\
                 将尝试删除本次保存项。请恢复桌面原分辨率并检查 NVIDIA Control Panel 中的 {}x{} 模式",
                spec.width,
                spec.height
            );
        }

        let after = enumerate_raw(api, display_id).with_context(|| {
            format!(
                "NVAPI custom mode 已保存且 trial 已恢复，但重新枚举 display {display_id:#010x} 失败；将清理本次保存项，请刷新 NVIDIA Control Panel 后重试"
            )
        })?;
        let added = added_mode_indices(&before, &after);
        let matches = added
            .iter()
            .copied()
            .filter(|index| same_requested_mode(&expected, &fingerprint(&after[*index])))
            .collect::<Vec<_>>();
        let [index] = matches.as_slice() else {
            bail!(
                "NVAPI custom mode 已保存且 trial 已恢复，但新增项所有权不唯一（新增 {} 项、匹配 {} 项）；\
                 已尝试清理本次保存项。请在 NVIDIA Control Panel 检查并删除重复项后刷新",
                added.len(),
                matches.len()
            );
        };
        let created = CreatedCustomMode {
            fingerprint: fingerprint(&after[*index]),
            backend: CustomModeBackend::NvApi,
        };
        saved_mode_guard.disarm();
        Ok(created)
    }

    unsafe fn create_ct(
        api: &NvApi,
        display_id: u32,
        spec: CustomResolutionSpec,
        expected: CustomModeFingerprint,
        timing: NvCplCustomTiming,
        before: Vec<NvCustomDisplay>,
    ) -> Result<CreatedCustomMode> {
        let nvcpl = NvCplSession::open()?;
        let actual = fingerprint_from_nvcpl(spec, &timing)?;
        if actual != expected {
            bail!("CT 创建 timing 与准备阶段不一致，拒绝提交");
        }

        let mut timing_for_save = timing;
        crate::diagnostics::record(
            "nvidia_ct_create_request",
            serde_json::json!({
                "display_id":display_id, "expected":expected, "timing":timing,
                "address":primary_nvcpl_address(),
            }),
        );
        if let Err(error) = nvcpl.save(&mut timing_for_save) {
            crate::diagnostics::checkpoint("nvidia_ct_save_failed", false);
            return Err(error).with_context(|| {
                format!("NVIDIA display {display_id:#010x} 的 CT Set/Save 未完成")
            });
        }
        let mut resolution = unsupported_resolution_from_timing(&timing_for_save);
        if let Err(error) = nvcpl.publish(&mut resolution) {
            let cleanup = nvcpl.delete(&mut timing_for_save);
            return match cleanup {
                Ok(()) => Err(error).context(
                    "CT custom timing 已保存但 Windows cache 发布失败（cache 可能残留）；已删除 CT 保存项。请在 NVIDIA Control Panel 检查并重新测试该模式",
                ),
                Err(cleanup_error) => bail!(
                    "CT custom timing 已保存但 Windows cache 发布失败（cache 可能残留）: {error:#}；\
                     CT 删除也失败: {cleanup_error:#}。请在 NVIDIA Control Panel 手动检查并删除该模式后重试"
                ),
            };
        }
        let mut saved_mode_guard = CtSavedModeGuard::new(&nvcpl, &mut timing_for_save);

        let after = enumerate_raw(api, display_id).with_context(|| {
            format!(
                "CT custom mode 已保存并发布 Windows cache，但重新枚举 display {display_id:#010x} 失败；将删除 CT 保存项，Windows cache 可能残留，请在 NVIDIA Control Panel 检查后重试"
            )
        })?;
        let added = added_mode_indices(&before, &after);
        let matches = added
            .iter()
            .copied()
            .filter(|index| same_requested_mode(&expected, &fingerprint(&after[*index])))
            .collect::<Vec<_>>();
        let [index] = matches.as_slice() else {
            bail!(
                "CT custom mode 保存后新增项所有权不唯一（新增 {} 项、匹配 {} 项）；\
                 已尝试删除 CT 保存项，Windows cache 可能残留。请在 NVIDIA Control Panel 检查重复项后刷新",
                added.len(),
                matches.len()
            );
        };
        let created = CreatedCustomMode {
            fingerprint: fingerprint(&after[*index]),
            backend: CustomModeBackend::Ct,
        };
        saved_mode_guard.disarm();
        Ok(created)
    }

    pub(super) fn publish_existing_custom_mode(
        mode: &CustomModeFingerprint,
        backend: CustomModeBackend,
    ) -> Result<()> {
        match backend {
            CustomModeBackend::Ct => {
                let nvcpl = NvCplCacheSession::open().with_context(|| {
                    "该 custom mode 由 CT backend 创建，但 NVIDIA Windows 模式 cache 发布能力当前不可用；\
                     无法刷新 Windows unsupported-resolution cache。请在 NVIDIA Control Panel \
                     重新测试并保存该分辨率，之后刷新 ValStretch 再试"
                })?;
                let mut resolution = unsupported_resolution_from_fingerprint(mode)?;
                nvcpl.publish(&mut resolution)
            }
            CustomModeBackend::NvApi => {
                let nvcpl = NvCplCacheSession::open().with_context(|| {
                    format!(
                        "该 custom mode 由公开 NVAPI backend 创建，且 NVIDIA 控制面板 cache \
                         发布能力当前不可用。请在 NVIDIA Control Panel 的“更改分辨率 -> 自定义”中\
                         测试并保存 {}x{}@{}Hz，完成后刷新 ValStretch 再试",
                        mode.width, mode.height, mode.logical_refresh_hz
                    )
                })?;
                let mut resolution = unsupported_resolution_from_fingerprint(mode)?;
                nvcpl.publish(&mut resolution)
            }
        }
    }

    pub(super) fn delete_custom_mode(
        display_id: u32,
        expected: &CustomModeFingerprint,
        backend: CustomModeBackend,
    ) -> Result<()> {
        if !delete_custom_mode_if_present(display_id, expected, backend)? {
            bail!("要删除的 custom mode 不存在，未执行任何删除");
        }
        Ok(())
    }

    pub(super) fn delete_custom_mode_if_present(
        display_id: u32,
        expected: &CustomModeFingerprint,
        backend: CustomModeBackend,
    ) -> Result<bool> {
        unsafe {
            let api = NvApi::load()?;
            let mut modes = enumerate_raw(api_ref(&api), display_id)?;
            let indices = modes
                .iter()
                .enumerate()
                .filter_map(|(index, mode)| {
                    (same_catalog_mode(expected, &fingerprint(mode))).then_some(index)
                })
                .collect::<Vec<_>>();
            let index = match indices.as_slice() {
                [] => return Ok(false),
                [index] => *index,
                _ => bail!(
                    "删除 custom mode 最多允许精确匹配 1 项，实际匹配 {} 项；拒绝删除",
                    indices.len()
                ),
            };

            match backend {
                CustomModeBackend::NvApi => {
                    delete_raw_with_api(&api, display_id, &mut modes[index])?;
                }
                CustomModeBackend::Ct => {
                    let nvcpl = NvCplSession::open().with_context(|| {
                        "该 custom mode 由 CT backend 创建，但 NVIDIA CT 组件当前不可用；\
                         为避免误删其他 backend 的 timing，未执行 NVAPI 删除。请修复 NVIDIA \
                         控制面板组件后重试"
                    })?;
                    let mut timing = nvcpl_timing_from_fingerprint(&fingerprint(&modes[index]))?;
                    nvcpl.delete(&mut timing)?;
                }
            }

            let remaining = enumerate_raw(&api, display_id)
                .context(
                    "删除请求已提交，但重新枚举验证失败；请刷新 NVIDIA Control Panel 确认模式状态",
                )?
                .iter()
                .filter(|mode| same_catalog_mode(expected, &fingerprint(mode)))
                .count();
            if remaining != 0 {
                bail!("报告删除成功，但重新枚举仍有 {remaining} 个匹配 custom mode；请在 NVIDIA Control Panel 手动确认后重试");
            }
            Ok(true)
        }
    }

    fn api_ref(api: &NvApi) -> &NvApi {
        api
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

    fn trace_ct_call(
        operation: &str,
        address: &mut NvCplDisplayAddress,
        timing: &mut NvCplCustomTiming,
        call: impl FnOnce(&mut NvCplDisplayAddress, &mut NvCplCustomTiming) -> i32,
    ) -> i32 {
        let trace = crate::diagnostics::Operation::begin(
            operation,
            serde_json::json!({
                "address":address, "timing":timing,
            }),
        );
        let status = call(address, timing);
        crate::diagnostics::record(
            "nvidia_ct_return",
            serde_json::json!({
                "operation":operation, "status":status, "address":address, "timing":timing,
            }),
        );
        trace.finish(&check_nvcpl(status, operation));
        status
    }

    fn save_ct_with(
        timing: &mut NvCplCustomTiming,
        mut test: impl FnMut(u32, &str, &mut NvCplCustomTiming) -> i32,
    ) -> Result<()> {
        let requested = *timing;
        let set_status = test(NVCPL_CT_SET, "NvCplApiCTTest(Set)", timing);
        if set_status != NVCPL_OK {
            return Err(ct_save_error("Set", set_status, &requested, None));
        }
        let save_status = test(NVCPL_CT_SAVE, "NvCplApiCTTest(Save)", timing);
        if save_status == NVCPL_OK {
            return Ok(());
        }
        let revert_status = test(NVCPL_CT_REVERT, "NvCplApiCTTest(Revert)", timing);
        Err(ct_save_error(
            "Save",
            save_status,
            &requested,
            Some(revert_status),
        ))
    }

    fn ct_save_error(
        stage: &str,
        status: i32,
        timing: &NvCplCustomTiming,
        revert: Option<i32>,
    ) -> anyhow::Error {
        let rollback = match revert {
            Some(NVCPL_OK) => "Set 已撤销（Revert 返回 0）".to_string(),
            Some(code) => format!("Revert 也返回错误码 {code}，未确认撤销；请先在 Windows 显示设置中确认并恢复原桌面模式"),
            None => "Set 未确认成功，当前显示状态需检查".to_string(),
        };
        anyhow::anyhow!(
            "NvCplApiCTTest({stage}) 返回错误码 {status}，请求 {}x{}@{}Hz / {}bpp（GPU 0 / display 0）；{rollback}。驱动未提供具体拒绝原因，请在 NVIDIA 控制面板中核验同一显示器的该模式能否测试并保存；确认保存成功后刷新 ValStretch 并重试。若控制面板也拒绝或问题持续，请导出诊断报告以核对 timing、设备映射和驱动组件，不会自动降低刷新率或切换创建方式",
            timing.logical_x, timing.logical_y, timing.refresh_hz, timing.depth,
        )
    }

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
            color_format: 0,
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

    fn timing_input_for_spec(spec: CustomResolutionSpec) -> NvTimingInput {
        NvTimingInput {
            version: make_version::<NvTimingInput>(1),
            width: spec.width,
            height: spec.height,
            refresh_rate: spec.refresh_rate.numerator as f32 / spec.refresh_rate.denominator as f32,
            flag: NvTimingFlag {
                scaling: NV_SCALING_GPU_SCALING_TO_CLOSEST,
                ..Default::default()
            },
            timing_type: NV_TIMING_OVERRIDE_AUTO,
        }
    }

    fn validate_calculated_timing(spec: CustomResolutionSpec, timing: &NvTiming) -> Result<()> {
        anyhow::ensure!(
            timing.h_visible > 0 && timing.v_visible > 0,
            "NvAPI_DISP_GetTiming 为源模式 {}x{} 返回无效可见尺寸 {}x{}",
            spec.width,
            spec.height,
            timing.h_visible,
            timing.v_visible
        );
        anyhow::ensure!(
            timing.h_total >= timing.h_visible && timing.v_total >= timing.v_visible,
            "NvAPI_DISP_GetTiming 返回无效 timing: visible={}x{}, total={}x{}",
            timing.h_visible,
            timing.v_visible,
            timing.h_total,
            timing.v_total
        );
        Ok(())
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

    unsafe fn delete_raw_with_api(
        api: &NvApi,
        display_id: u32,
        custom_display: &mut NvCustomDisplay,
    ) -> Result<()> {
        let delete: DeleteCustomDisplayFn = std::mem::transmute(
            api.query_raw(DELETE_CUSTOM_DISPLAY_ID, "NvAPI_DISP_DeleteCustomDisplay")?,
        );
        let mut mutable_display_id = display_id;
        let status = delete(&mut mutable_display_id, 1, custom_display);
        if status != NVAPI_OK {
            bail!("NvAPI_DISP_DeleteCustomDisplay(display={display_id:#010x}) 返回错误码 {status}");
        }
        Ok(())
    }

    unsafe fn revert_trial(revert: &RevertCustomDisplayTrialFn, display_id: u32) -> Result<()> {
        let mut mutable_display_id = display_id;
        let status = revert(&mut mutable_display_id, 1);
        if status != NVAPI_OK {
            bail!(
                "NvAPI_DISP_RevertCustomDisplayTrial(display={display_id:#010x}) 返回错误码 {status}"
            );
        }
        Ok(())
    }

    fn result_summary(result: &Result<()>) -> String {
        match result {
            Ok(()) => "成功".to_string(),
            Err(error) => format!("失败: {error:#}"),
        }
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

    fn fingerprint_from_nvcpl(
        spec: CustomResolutionSpec,
        timing: &NvCplCustomTiming,
    ) -> Result<CustomModeFingerprint> {
        let h_visible = u16::try_from(timing.back_end_x).context("CT timing 后端宽度超出 u16")?;
        let v_visible = u16::try_from(timing.back_end_y).context("CT timing 后端高度超出 u16")?;
        let h_front_porch =
            u16::try_from(timing.horizontal_front_porch).context("CT timing 水平前沿超出 u16")?;
        let h_sync_width = u16::try_from(timing.horizontal_sync_width)
            .context("CT timing 水平同步宽度超出 u16")?;
        let h_total =
            u16::try_from(timing.horizontal_total).context("CT timing 水平总宽度超出 u16")?;
        let v_front_porch =
            u16::try_from(timing.vertical_front_porch).context("CT timing 垂直前沿超出 u16")?;
        let v_sync_width =
            u16::try_from(timing.vertical_sync_width).context("CT timing 垂直同步宽度超出 u16")?;
        let v_total =
            u16::try_from(timing.vertical_total).context("CT timing 垂直总高度超出 u16")?;
        let interlaced =
            u16::try_from(timing.is_interlaced).context("CT timing 隔行标记超出 u16")?;
        let logical_refresh_hz =
            u16::try_from(timing.refresh_hz).context("CT timing 刷新率超出 u16")?;
        let h_sync_polarity = u8::try_from(timing.horizontal_negative_polarity)
            .context("CT timing 水平极性超出 u8")?;
        let v_sync_polarity =
            u8::try_from(timing.vertical_negative_polarity).context("CT timing 垂直极性超出 u8")?;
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

    fn nvcpl_timing_request(spec: CustomResolutionSpec) -> Result<NvCplCustomTiming> {
        let refresh_hz = u64::from(spec.refresh_rate.numerator)
            .checked_add(u64::from(spec.refresh_rate.denominator / 2))
            .and_then(|value| value.checked_div(u64::from(spec.refresh_rate.denominator)))
            .context("CT custom mode 刷新率超出整数范围")?;
        Ok(NvCplCustomTiming {
            size: std::mem::size_of::<NvCplCustomTiming>() as u32,
            logical_x: spec.width,
            logical_y: spec.height,
            depth: spec.depth,
            refresh_hz: u32::try_from(refresh_hz).context("CT custom mode 刷新率超出 u32")?,
            requested_refresh: spec.refresh_rate.numerator as f32
                / spec.refresh_rate.denominator as f32,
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
            timing_formula: NVCPL_TIMING_FORMULA_AUTO,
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
        fn ct_save_failure_reports_request_and_actual_revert_outcome() {
            for revert_status in [0, 7] {
                let mut timing = NvCplCustomTiming {
                    logical_x: 1280,
                    logical_y: 882,
                    depth: 32,
                    refresh_hz: 300,
                    ..Default::default()
                };
                let mut calls = Vec::new();
                let error = save_ct_with(&mut timing, |action, _, _| {
                    calls.push(action);
                    match action {
                        NVCPL_CT_SET => 0,
                        NVCPL_CT_SAVE => 1,
                        NVCPL_CT_REVERT => revert_status,
                        _ => unreachable!(),
                    }
                })
                .unwrap_err()
                .to_string();
                assert_eq!(calls, [NVCPL_CT_SET, NVCPL_CT_SAVE, NVCPL_CT_REVERT]);
                assert!(error.contains("Save) 返回错误码 1"));
                assert!(error.contains("1280x882@300Hz"));
                assert!(error.contains("刷新 ValStretch 并重试"));
                assert_eq!(error.contains("Set 已撤销"), revert_status == 0);
                assert_eq!(error.contains("未确认撤销"), revert_status != 0);
            }
        }

        #[test]
        fn ct_set_failure_does_not_save_or_claim_reversion() {
            let mut timing = NvCplCustomTiming::default();
            let mut calls = Vec::new();
            let error = save_ct_with(&mut timing, |action, _, _| {
                calls.push(action);
                1
            })
            .unwrap_err()
            .to_string();
            assert_eq!(calls, [NVCPL_CT_SET]);
            assert!(error.contains("Set 未确认成功"));
            assert!(!error.contains("Set 已撤销"));
        }

        #[test]
        fn official_nvapi_custom_display_layout_sizes_match() {
            assert_eq!(std::mem::size_of::<NvTimingExt>(), 64);
            assert_eq!(std::mem::size_of::<NvTiming>(), 96);
            assert_eq!(std::mem::size_of::<NvTimingFlag>(), 12);
            assert_eq!(std::mem::align_of::<NvTimingFlag>(), 4);
            assert_eq!(std::mem::offset_of!(NvTimingFlag, format), 4);
            assert_eq!(std::mem::offset_of!(NvTimingFlag, scaling), 8);
            assert_eq!(std::mem::size_of::<NvTimingInput>(), 32);
            assert_eq!(std::mem::offset_of!(NvTimingInput, flag), 16);
            assert_eq!(std::mem::offset_of!(NvTimingInput, timing_type), 28);
            assert_eq!(make_version::<NvTimingInput>(1), 0x0001_0020);
            assert_eq!(std::mem::size_of::<NvCustomDisplay>(), 144);
            assert_eq!(std::mem::size_of::<NvCplCustomTiming>(), 100);
            assert_eq!(std::mem::size_of::<NvCplUnsupportedResolution>(), 28);
        }

        #[test]
        fn nvcpl_custom_timing_abi_matches_installed_api() {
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
        fn nvcpl_timing_request_uses_driver_auto_formula() {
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
        #[ignore = "queries the installed NVIDIA control panel API custom timing calculation without creating a mode"]
        fn primary_1980_nvcpl_timing_read_only_probe() {
            use std::ffi::c_void;
            use windows::core::s;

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

            unsafe {
                // 走生产加载器，因此这个探针在只装了控制面板的机器上同样可用。
                let module =
                    NvCplLibrary::load_first_usable("nvcpl.dll", Ok).expect("load nvcpl.dll");
                let init: InitFn = module
                    .symbol(s!("NvCplApiInit"), "NvCplApiInit")
                    .expect("NvCplApiInit");
                let calc: CalcFn = module
                    .symbol(s!("NvCplApiCTCalc"), "NvCplApiCTCalc")
                    .expect("NvCplApiCTCalc");
                let close: CloseFn = module
                    .symbol(s!("NvCplApiClose"), "NvCplApiClose")
                    .expect("NvCplApiClose");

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
                drop(module);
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
    use super::{
        CreatedCustomMode, CustomModeBackend, CustomModeFingerprint, CustomResolutionSpec,
        PreparedCustomMode,
    };
    use anyhow::{bail, Result};

    pub(super) fn enumerate_custom_modes(_display_id: u32) -> Result<Vec<CustomModeFingerprint>> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn prepare_custom_mode(
        _display_id: u32,
        _spec: CustomResolutionSpec,
    ) -> Result<PreparedCustomMode> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn create_and_apply_prepared_custom_mode(
        _display_id: u32,
        _spec: CustomResolutionSpec,
        _expected: &PreparedCustomMode,
    ) -> Result<CreatedCustomMode> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn publish_existing_custom_mode(
        _fingerprint: &CustomModeFingerprint,
        _backend: CustomModeBackend,
    ) -> Result<()> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn delete_custom_mode(
        _display_id: u32,
        _fingerprint: &CustomModeFingerprint,
        _backend: CustomModeBackend,
    ) -> Result<()> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn delete_custom_mode_if_present(
        _display_id: u32,
        _fingerprint: &CustomModeFingerprint,
        _backend: CustomModeBackend,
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
    fn backend_metadata_is_not_part_of_fingerprint_serialization() {
        let encoded = serde_json::to_string(&sample_fingerprint()).unwrap();

        assert!(!encoded.contains("backend"));
        assert!(!encoded.contains("nv_api"));
    }

    #[test]
    fn saved_modes_keep_backend_cleanup_armed_until_post_save_validation_succeeds() {
        let source = include_str!("custom_resolution.rs").replace("\r\n", "\n");
        let production = source
            .rsplit_once("\n#[cfg(test)]\nmod tests {")
            .expect("top-level test module must exist")
            .0;

        assert!(production.contains("struct NvApiSavedModeGuard"));
        assert!(production.contains("struct CtSavedModeGuard"));
        assert_eq!(production.matches("saved_mode_guard.disarm();").count(), 2);
        assert!(!production.contains("；+"));
        assert!(!production.contains("Control Panel +"));
    }

    #[test]
    fn cache_only_publication_does_not_require_custom_timing_exports() {
        let source = include_str!("custom_resolution.rs");
        let cache_impl = source
            .split_once("impl NvCplCacheSession {")
            .expect("cache-only session implementation must exist")
            .1
            .split_once("impl Drop for NvCplCacheSession")
            .expect("cache-only session drop implementation must exist")
            .0;

        assert!(cache_impl.contains("NvCplApiAddUnsupportedResolutionToCache"));
        assert!(!cache_impl.contains("NvCplApiCTCalc"));
        assert!(!cache_impl.contains("NvCplApiCTTest"));
        assert!(!cache_impl.contains("NvCplApiCTDelete"));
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
