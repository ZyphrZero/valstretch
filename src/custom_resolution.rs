//! 禁用监视器路线专用的 NVIDIA custom display 管理。
//!
//! 这里使用 NVIDIA 官方 NVAPI SDK 中公开的 custom display API。创建函数会明确执行
//! timing 计算、硬件试用、保存与重新枚举验证；任何一步失败都返回错误并尝试撤销试用。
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

/// 计算、试用并保存一个此前不存在的 custom display。
///
/// 成功返回后该 trial 仍是当前硬件配置；恢复时应先调用
/// [`revert_custom_display_trial`]，再用 [`delete_custom_mode`] 删除本次保存项。
pub fn create_and_apply_custom_mode(
    display_id: u32,
    spec: CustomResolutionSpec,
) -> Result<CustomModeFingerprint> {
    let expected = prepare_custom_mode(display_id, spec)?;
    create_and_apply_prepared_custom_mode(display_id, spec, &expected)?;
    Ok(expected)
}

/// 应用一个已经由 [`prepare_custom_mode`] 计算并写入恢复 journal 的模式。
pub fn create_and_apply_prepared_custom_mode(
    display_id: u32,
    spec: CustomResolutionSpec,
    expected: &CustomModeFingerprint,
) -> Result<()> {
    spec.validate()?;
    imp::create_and_apply_prepared_custom_mode(display_id, spec, expected)
}

/// 撤销 `TryCustomDisplay` 改变的硬件显示配置。
pub fn revert_custom_display_trial(display_id: u32) -> Result<()> {
    imp::revert_custom_display_trial(display_id)
}

/// 精确删除与 fingerprint 匹配的 custom display。
pub fn delete_custom_mode(display_id: u32, fingerprint: &CustomModeFingerprint) -> Result<()> {
    imp::delete_custom_mode(display_id, fingerprint)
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
    use super::{CustomModeFingerprint, CustomResolutionSpec};
    use crate::nvapi::{NvApi, OK as NVAPI_OK};
    use anyhow::{bail, Context, Result};

    const GET_TIMING_ID: u32 = 0x1751_67E9;
    const ENUM_CUSTOM_DISPLAY_ID: u32 = 0xA207_2D59;
    const TRY_CUSTOM_DISPLAY_ID: u32 = 0x1F7D_B630;
    const DELETE_CUSTOM_DISPLAY_ID: u32 = 0x552E_5B9B;
    const SAVE_CUSTOM_DISPLAY_ID: u32 = 0x4988_2876;
    const REVERT_CUSTOM_DISPLAY_TRIAL_ID: u32 = 0xCBBD_40F0;

    const NVAPI_END_ENUMERATION: i32 = -7;
    const NV_TIMING_OVERRIDE_AUTO: i32 = 1;
    const MAX_CUSTOM_MODES: u32 = 4096;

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

    type GetTimingFn = unsafe extern "C" fn(u32, *mut NvTimingInput, *mut NvTiming) -> i32;
    type EnumCustomDisplayFn = unsafe extern "C" fn(u32, u32, *mut NvCustomDisplay) -> i32;
    type TryCustomDisplayFn = unsafe extern "C" fn(*mut u32, u32, *mut NvCustomDisplay) -> i32;
    type DeleteCustomDisplayFn = unsafe extern "C" fn(*mut u32, u32, *mut NvCustomDisplay) -> i32;
    type SaveCustomDisplayFn = unsafe extern "C" fn(*mut u32, u32, u32, u32) -> i32;
    type RevertCustomDisplayTrialFn = unsafe extern "C" fn(*mut u32, u32) -> i32;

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
            let api = NvApi::load()?;
            let custom_display = build_custom_display(&api, display_id, spec)?;
            let expected = fingerprint(&custom_display);
            let existing = enumerate_raw(&api, display_id)?;
            if existing.iter().any(|mode| fingerprint(mode) == expected) {
                bail!(
                    "NVIDIA display ID {display_id:#010x} 已存在完全相同的 custom mode，拒绝把用户模式标记为本事务所有"
                );
            }
            Ok(expected)
        }
    }

    pub(super) fn create_and_apply_prepared_custom_mode(
        display_id: u32,
        spec: CustomResolutionSpec,
        expected: &CustomModeFingerprint,
    ) -> Result<()> {
        unsafe {
            let api = NvApi::load()?;
            let mut custom_display = build_custom_display(&api, display_id, spec)?;
            let actual = fingerprint(&custom_display);
            if actual != *expected {
                bail!(
                    "准备阶段与应用阶段生成的 custom timing 不一致，拒绝提交（expected={expected:?}, actual={actual:?}）"
                );
            }
            let existing = enumerate_raw(&api, display_id)?;
            if existing.iter().any(|mode| fingerprint(mode) == *expected) {
                bail!("应用前发现预期 custom mode 已存在，拒绝覆盖或接管用户/并发创建的模式");
            }

            let try_custom: TryCustomDisplayFn = std::mem::transmute(
                api.query_raw(TRY_CUSTOM_DISPLAY_ID, "NvAPI_DISP_TryCustomDisplay")?,
            );
            let mut mutable_display_id = display_id;
            let status = try_custom(&mut mutable_display_id, 1, &mut custom_display);
            if status != NVAPI_OK {
                bail!(
                    "NvAPI_DISP_TryCustomDisplay(display={display_id:#010x}, {}x{}) 返回错误码 {status}",
                    spec.width,
                    spec.height
                );
            }

            let save: SaveCustomDisplayFn = std::mem::transmute(
                api.query_raw(SAVE_CUSTOM_DISPLAY_ID, "NvAPI_DISP_SaveCustomDisplay")?,
            );
            // 绑定当前 output 与 monitor，避免保存项扩散到其他端口或 EDID。
            let save_status = save(&mut mutable_display_id, 1, 1, 1);
            if save_status != NVAPI_OK {
                let revert_error = revert_with_api(&api, display_id).err();
                match revert_error {
                    Some(error) => bail!(
                        "NvAPI_DISP_SaveCustomDisplay 返回错误码 {save_status}；同时撤销 trial 失败: {error:#}"
                    ),
                    None => bail!(
                        "NvAPI_DISP_SaveCustomDisplay 返回错误码 {save_status}；trial 已撤销"
                    ),
                }
            }

            let saved_modes = match enumerate_raw(&api, display_id) {
                Ok(modes) => modes,
                Err(error) => {
                    let cleanup = cleanup_failed_save(&api, display_id, &mut custom_display);
                    return match cleanup {
                        Ok(()) => Err(error).context(
                            "custom mode 保存后重新枚举失败；已删除保存项并撤销 trial",
                        ),
                        Err(cleanup_error) => bail!(
                            "custom mode 保存后重新枚举失败: {error:#}；清理也失败: {cleanup_error:#}"
                        ),
                    };
                }
            };
            let matches = saved_modes
                .iter()
                .filter(|mode| fingerprint(mode) == *expected)
                .count();
            if matches != 1 {
                let cleanup = cleanup_failed_save(&api, display_id, &mut custom_display);
                match cleanup {
                    Ok(()) => bail!(
                        "custom mode 保存后应精确枚举到 1 项，实际为 {matches}；已清理"
                    ),
                    Err(cleanup_error) => bail!(
                        "custom mode 保存后应精确枚举到 1 项，实际为 {matches}；清理失败: {cleanup_error:#}"
                    ),
                }
            }

            Ok(())
        }
    }

    pub(super) fn revert_custom_display_trial(display_id: u32) -> Result<()> {
        let api = NvApi::load()?;
        revert_with_api(&api, display_id)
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
            let mut modes = enumerate_raw(&api, display_id)?;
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

            let delete: DeleteCustomDisplayFn = std::mem::transmute(
                api.query_raw(DELETE_CUSTOM_DISPLAY_ID, "NvAPI_DISP_DeleteCustomDisplay")?,
            );
            let mut mutable_display_id = display_id;
            let status = delete(&mut mutable_display_id, 1, &mut modes[index]);
            if status != NVAPI_OK {
                bail!("NvAPI_DISP_DeleteCustomDisplay 返回错误码 {status}");
            }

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

    unsafe fn build_custom_display(
        api: &NvApi,
        display_id: u32,
        spec: CustomResolutionSpec,
    ) -> Result<NvCustomDisplay> {
        let get_timing: GetTimingFn =
            std::mem::transmute(api.query_raw(GET_TIMING_ID, "NvAPI_DISP_GetTiming")?);
        let mut timing_input = NvTimingInput {
            version: make_version::<NvTimingInput>(1),
            width: spec.width,
            height: spec.height,
            refresh_rate: spec.refresh_rate.numerator as f32 / spec.refresh_rate.denominator as f32,
            flag: NvTimingFlag::default(),
            // 官方头文件要求当前使用 AUTO，不自行猜测 CVT/DMT fallback。
            timing_type: NV_TIMING_OVERRIDE_AUTO,
        };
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
        if timing.h_visible as u32 != spec.width || timing.v_visible as u32 != spec.height {
            bail!(
                "NvAPI_DISP_GetTiming 返回的可见尺寸 {}x{} 与请求 {}x{} 不一致",
                timing.h_visible,
                timing.v_visible,
                spec.width,
                spec.height
            );
        }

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

    fn revert_with_api(api: &NvApi, display_id: u32) -> Result<()> {
        unsafe {
            let revert: RevertCustomDisplayTrialFn = std::mem::transmute(api.query_raw(
                REVERT_CUSTOM_DISPLAY_TRIAL_ID,
                "NvAPI_DISP_RevertCustomDisplayTrial",
            )?);
            let mut mutable_display_id = display_id;
            let status = revert(&mut mutable_display_id, 1);
            if status != NVAPI_OK {
                bail!("NvAPI_DISP_RevertCustomDisplayTrial 返回错误码 {status}");
            }
            Ok(())
        }
    }

    unsafe fn cleanup_failed_save(
        api: &NvApi,
        display_id: u32,
        custom_display: &mut NvCustomDisplay,
    ) -> Result<()> {
        let mut errors = Vec::new();
        let delete: DeleteCustomDisplayFn = std::mem::transmute(
            api.query_raw(DELETE_CUSTOM_DISPLAY_ID, "NvAPI_DISP_DeleteCustomDisplay")?,
        );
        let mut mutable_display_id = display_id;
        let status = delete(&mut mutable_display_id, 1, custom_display);
        if status != NVAPI_OK {
            errors.push(format!("删除保存项返回错误码 {status}"));
        }
        if let Err(error) = revert_with_api(api, display_id) {
            errors.push(format!("撤销 trial 失败: {error:#}"));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            bail!(errors.join("；"))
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
    ) -> Result<()> {
        bail!("NVIDIA custom display 仅支持 Windows")
    }

    pub(super) fn revert_custom_display_trial(_display_id: u32) -> Result<()> {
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
