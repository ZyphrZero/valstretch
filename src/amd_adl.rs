//! AMD Display Library (ADL2) timing-override bindings.

#![cfg(windows)]

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::slice;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Memory::{
    GetProcessHeap, HeapAlloc, HeapFree, HEAP_FLAGS, HEAP_ZERO_MEMORY,
};

const ADL_OK: i32 = 0;
const ADL_MAX_PATH: usize = 256;
const MAX_ADAPTERS: usize = 64;
const MAX_TIMING_OVERRIDES: usize = 512;
const DISPLAY_CONNECTED: i32 = 0x0000_0001;
const DISPLAY_MAPPED: i32 = 0x0000_0002;
const MODE_TIMING_STANDARD_CVT: i32 = 0x0000_0001;
const TIMING_FLAG_INTERLACED: i32 = 0x0000_0002;

type AdlContext = *mut c_void;
type MainAllocFn = unsafe extern "system" fn(i32) -> *mut c_void;
type MainControlCreateFn = unsafe extern "C" fn(MainAllocFn, i32, *mut AdlContext) -> i32;
type MainControlDestroyFn = unsafe extern "C" fn(AdlContext) -> i32;
type AdapterNumberFn = unsafe extern "C" fn(AdlContext, *mut i32) -> i32;
type AdapterInfoFn = unsafe extern "C" fn(AdlContext, *mut AdapterInfo, i32) -> i32;
type DisplayInfoFn =
    unsafe extern "C" fn(AdlContext, i32, *mut i32, *mut *mut AdlDisplayInfo, i32) -> i32;
type ModeTimingCapsFn = unsafe extern "C" fn(AdlContext, i32, *mut i32) -> i32;
type ModeTimingListFn =
    unsafe extern "C" fn(AdlContext, i32, AdlDisplayId, *mut i32, *mut *mut AmdModeIdentity) -> i32;
type ModeTimingGetFn = unsafe extern "C" fn(
    AdlContext,
    i32,
    AdlDisplayId,
    *mut AdlDisplayModeX2,
    *mut AmdModeIdentity,
) -> i32;
type ModeTimingSetFn = unsafe extern "C" fn(AdlContext, i32, i32, *mut AmdModeIdentity, i32) -> i32;
type ModeTimingDeleteFn =
    unsafe extern "C" fn(AdlContext, i32, AdlDisplayId, *mut AdlDisplayModeX2, i32) -> i32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AmdDisplayTarget {
    pub adapter_index: i32,
    pub display_index: i32,
    pub bus_number: i32,
    pub device_number: i32,
    pub function_number: i32,
    pub gdi_device_name: String,
    display_id: AdlDisplayId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AmdCustomMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    raw: AmdModeIdentity,
}

impl AmdCustomMode {
    fn from_raw(raw: AmdModeIdentity) -> Result<Self> {
        Ok(Self {
            width: positive_u32("mode width", raw.width)?,
            height: positive_u32("mode height", raw.height)?,
            refresh_hz: positive_u32("refresh rate", raw.refresh_rate)?,
            raw,
        })
    }

    fn matches_request(&self, width: u32, height: u32, refresh_hz: u32) -> bool {
        self.width == width && self.height == height && self.refresh_hz == refresh_hz
    }

    pub(crate) fn identity(self) -> AmdModeIdentity {
        self.raw
    }
}

pub(crate) struct AmdAdl {
    module: HMODULE,
    context: AdlContext,
    destroy: MainControlDestroyFn,
    adapter_number: AdapterNumberFn,
    adapter_info: AdapterInfoFn,
    display_info: DisplayInfoFn,
    mode_timing_caps: ModeTimingCapsFn,
    mode_timing_list: ModeTimingListFn,
    mode_timing_get: ModeTimingGetFn,
    mode_timing_set: ModeTimingSetFn,
    mode_timing_delete: ModeTimingDeleteFn,
}

impl AmdAdl {
    pub(crate) fn load() -> Result<Self> {
        unsafe {
            let dll = "atiadlxx.dll"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<_>>();
            let module = LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map_err(|error| anyhow!("加载 atiadlxx.dll 失败: {error}"))?;

            let result = (|| -> Result<Self> {
                let create: MainControlCreateFn = load_fn(module, b"ADL2_Main_Control_Create\0")?;
                let destroy = load_fn(module, b"ADL2_Main_Control_Destroy\0")?;
                let adapter_number = load_fn(module, b"ADL2_Adapter_NumberOfAdapters_Get\0")?;
                let adapter_info = load_fn(module, b"ADL2_Adapter_AdapterInfo_Get\0")?;
                let display_info = load_fn(module, b"ADL2_Display_DisplayInfo_Get\0")?;
                let mode_timing_caps = load_fn(module, b"ADL2_Adapter_ModeTimingOverride_Caps\0")?;
                let mode_timing_list =
                    load_fn(module, b"ADL2_Display_ModeTimingOverrideListX3_Get\0")?;
                let mode_timing_get = load_fn(module, b"ADL2_Display_ModeTimingOverrideX3_Get\0")?;
                let mode_timing_set = load_fn(module, b"ADL2_Display_ModeTimingOverrideX2_Set\0")?;
                let mode_timing_delete =
                    load_fn(module, b"ADL2_Display_ModeTimingOverride_Delete\0")?;

                let mut context = std::ptr::null_mut();
                check(
                    create(adl_alloc, 1, &mut context),
                    "ADL2_Main_Control_Create",
                )?;
                if context.is_null() {
                    bail!("ADL2_Main_Control_Create 返回空 context");
                }

                Ok(Self {
                    module,
                    context,
                    destroy,
                    adapter_number,
                    adapter_info,
                    display_info,
                    mode_timing_caps,
                    mode_timing_list,
                    mode_timing_get,
                    mode_timing_set,
                    mode_timing_delete,
                })
            })();
            if result.is_err() {
                let _ = FreeLibrary(module);
            }
            result
        }
    }

    pub(crate) fn context(&self) -> *mut c_void {
        self.context
    }

    pub(crate) unsafe extern "system" fn free_memory_for_adlx(buffer: *mut *mut c_void) {
        if !buffer.is_null() && !(*buffer).is_null() {
            adl_free(*buffer);
            *buffer = std::ptr::null_mut();
        }
    }

    pub(crate) fn primary_target(&self, gdi_device_name: &str) -> Result<AmdDisplayTarget> {
        unsafe {
            let mut count = 0i32;
            check(
                (self.adapter_number)(self.context, &mut count),
                "ADL2_Adapter_NumberOfAdapters_Get",
            )?;
            if count <= 0 || count as usize > MAX_ADAPTERS {
                bail!("AMD adapter 数量无效: {count}");
            }

            let mut adapters = vec![AdapterInfo::default(); count as usize];
            for adapter in &mut adapters {
                adapter.size = size_of::<AdapterInfo>() as i32;
            }
            check(
                (self.adapter_info)(
                    self.context,
                    adapters.as_mut_ptr(),
                    i32::try_from(adapters.len() * size_of::<AdapterInfo>())
                        .context("AMD adapter buffer 过大")?,
                ),
                "ADL2_Adapter_AdapterInfo_Get",
            )?;

            let matches = adapters
                .iter()
                .filter(|adapter| {
                    adapter.present != 0
                        && adapter.exist != 0
                        && c_string(&adapter.display_name).eq_ignore_ascii_case(gdi_device_name)
                })
                .collect::<Vec<_>>();
            let [adapter] = matches.as_slice() else {
                bail!(
                    "AMD adapter 应精确匹配主显示器 {gdi_device_name}，实际为 {} 个",
                    matches.len()
                );
            };

            let mut display_count = 0i32;
            let mut display_ptr = std::ptr::null_mut();
            check(
                (self.display_info)(
                    self.context,
                    adapter.adapter_index,
                    &mut display_count,
                    &mut display_ptr,
                    1,
                ),
                "ADL2_Display_DisplayInfo_Get",
            )?;
            if display_count <= 0 || display_count as usize > MAX_ADAPTERS || display_ptr.is_null()
            {
                if !display_ptr.is_null() {
                    adl_free(display_ptr.cast());
                }
                bail!("AMD display 数量或指针无效: {display_count}");
            }

            let displays = slice::from_raw_parts(display_ptr, display_count as usize);
            let mapped = displays
                .iter()
                .filter(|display| {
                    display.info_value & (DISPLAY_CONNECTED | DISPLAY_MAPPED)
                        == DISPLAY_CONNECTED | DISPLAY_MAPPED
                })
                .collect::<Vec<_>>();
            let result = match mapped.as_slice() {
                [display] => {
                    let target = AmdDisplayTarget {
                        adapter_index: adapter.adapter_index,
                        display_index: display.id.logical_index,
                        bus_number: adapter.bus_number,
                        device_number: adapter.device_number,
                        function_number: adapter.function_number,
                        gdi_device_name: gdi_device_name.to_string(),
                        display_id: display.id,
                    };
                    Ok(target)
                }
                _ => Err(anyhow!(
                    "AMD 主 adapter 上应精确找到 1 个 connected+mapped display，实际为 {} 个",
                    mapped.len()
                )),
            };
            adl_free(display_ptr.cast());
            result
        }
    }

    pub(crate) fn enumerate_modes(&self, target: &AmdDisplayTarget) -> Result<Vec<AmdCustomMode>> {
        self.require_timing_override_support(target)?;
        unsafe {
            let mut count = 0i32;
            let mut mode_ptr = std::ptr::null_mut();
            check(
                (self.mode_timing_list)(
                    self.context,
                    target.adapter_index,
                    target.display_id,
                    &mut count,
                    &mut mode_ptr,
                ),
                "ADL2_Display_ModeTimingOverrideListX3_Get",
            )?;
            if count < 0 || count as usize > MAX_TIMING_OVERRIDES {
                if !mode_ptr.is_null() {
                    adl_free(mode_ptr.cast());
                }
                bail!("AMD timing override 数量无效: {count}");
            }
            if count == 0 {
                if !mode_ptr.is_null() {
                    adl_free(mode_ptr.cast());
                }
                return Ok(Vec::new());
            }
            if mode_ptr.is_null() {
                bail!("AMD timing override 列表返回空指针，数量为 {count}");
            }
            let raw = slice::from_raw_parts(mode_ptr, count as usize).to_vec();
            adl_free(mode_ptr.cast());
            raw.into_iter().map(AmdCustomMode::from_raw).collect()
        }
    }

    pub(crate) fn validate_mode(
        &self,
        target: &AmdDisplayTarget,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<()> {
        self.require_timing_override_support(target)?;
        validate_request(width, height, refresh_hz)?;
        let existing = self.enumerate_modes(target)?;
        if existing
            .iter()
            .any(|mode| mode.matches_request(width, height, refresh_hz))
        {
            bail!("AMD 驱动中已存在 {width}x{height}@{refresh_hz}Hz");
        }
        Ok(())
    }

    pub(crate) fn add_mode(
        &self,
        target: &AmdDisplayTarget,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<AmdCustomMode> {
        self.validate_mode(target, width, height, refresh_hz)?;
        let mut raw = self.generate_mode_info(target, width, height, refresh_hz)?;
        unsafe {
            check(
                (self.mode_timing_set)(
                    self.context,
                    target.adapter_index,
                    target.display_index,
                    &mut raw,
                    1,
                ),
                "ADL2_Display_ModeTimingOverrideX2_Set",
            )?;
        }

        let modes = self.enumerate_modes(target)?;
        let matches = modes
            .into_iter()
            .filter(|mode| mode.matches_request(width, height, refresh_hz))
            .collect::<Vec<_>>();
        let [created] = matches.as_slice() else {
            let cleanup = self.remove_request(target, width, height, refresh_hz);
            match cleanup {
                Ok(()) => bail!(
                    "AMD custom mode 创建后应精确枚举到 1 项，实际为 {}；已清理",
                    matches.len()
                ),
                Err(cleanup_error) => bail!(
                    "AMD custom mode 创建后应精确枚举到 1 项，实际为 {}；清理失败: {cleanup_error:#}",
                    matches.len()
                ),
            }
        };
        Ok(*created)
    }

    pub(crate) fn delete_mode(
        &self,
        target: &AmdDisplayTarget,
        expected: &AmdCustomMode,
    ) -> Result<()> {
        let modes = self.enumerate_modes(target)?;
        let matches = modes
            .iter()
            .filter(|mode| mode.raw == expected.raw)
            .collect::<Vec<_>>();
        let [current] = matches.as_slice() else {
            bail!(
                "删除前应精确找到 1 个 AMD timing override，实际为 {}",
                matches.len()
            );
        };

        self.delete_override(target, current.raw)?;

        let remaining = self.enumerate_modes(target)?;
        if remaining.iter().any(|mode| mode.raw == expected.raw) {
            bail!(
                "AMD 驱动报告删除成功，但 {}x{}@{}Hz 仍存在",
                expected.width,
                expected.height,
                expected.refresh_hz
            );
        }
        Ok(())
    }

    fn remove_request(
        &self,
        target: &AmdDisplayTarget,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<()> {
        self.delete_override(target, request_mode(width, height, refresh_hz)?)
    }

    fn delete_override(&self, target: &AmdDisplayTarget, raw: AmdModeIdentity) -> Result<()> {
        let mut mode = AdlDisplayModeX2 {
            width: raw.width,
            height: raw.height,
            scan_type: raw.detailed_timing.timing_flags & TIMING_FLAG_INTERLACED,
            refresh_rate: raw.refresh_rate,
            timing_standard: raw.timing_standard,
        };
        unsafe {
            check(
                (self.mode_timing_delete)(
                    self.context,
                    target.adapter_index,
                    target.display_id,
                    &mut mode,
                    1,
                ),
                "ADL2_Display_ModeTimingOverride_Delete",
            )
        }
    }

    fn require_timing_override_support(&self, target: &AmdDisplayTarget) -> Result<()> {
        unsafe {
            let mut supported = 0i32;
            check(
                (self.mode_timing_caps)(self.context, target.adapter_index, &mut supported),
                "ADL2_Adapter_ModeTimingOverride_Caps",
            )?;
            if supported != 1 {
                bail!(
                    "AMD adapter {} 不支持 display mode timing override",
                    target.adapter_index
                );
            }
            Ok(())
        }
    }

    fn generate_mode_info(
        &self,
        target: &AmdDisplayTarget,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<AmdModeIdentity> {
        validate_request(width, height, refresh_hz)?;
        let mut input = AdlDisplayModeX2 {
            width: width as i32,
            height: height as i32,
            scan_type: 0,
            refresh_rate: refresh_hz as i32,
            timing_standard: MODE_TIMING_STANDARD_CVT,
        };
        let mut output = AmdModeIdentity {
            detailed_timing: AdlDetailedTiming {
                size: size_of::<AdlDetailedTiming>() as i32,
                ..AdlDetailedTiming::default()
            },
            ..AmdModeIdentity::default()
        };
        unsafe {
            check(
                (self.mode_timing_get)(
                    self.context,
                    target.adapter_index,
                    target.display_id,
                    &mut input,
                    &mut output,
                ),
                "ADL2_Display_ModeTimingOverrideX3_Get",
            )?;
        }
        validate_generated_mode(&output, width, height, refresh_hz)?;
        Ok(output)
    }
}

impl Drop for AmdAdl {
    fn drop(&mut self) {
        unsafe {
            let status = (self.destroy)(self.context);
            if status != ADL_OK {
                log::warn!("ADL2_Main_Control_Destroy 返回错误码 {status}");
            }
            let _ = FreeLibrary(self.module);
        }
    }
}

fn validate_request(width: u32, height: u32, refresh_hz: u32) -> Result<()> {
    if width < 320 || height < 200 {
        bail!("AMD custom mode 分辨率过小: {width}x{height}");
    }
    if refresh_hz == 0 {
        bail!("AMD custom mode 刷新率必须大于 0");
    }
    i32::try_from(width).context("AMD custom mode width 超出 i32")?;
    i32::try_from(height).context("AMD custom mode height 超出 i32")?;
    i32::try_from(refresh_hz).context("AMD custom mode refresh rate 超出 i32")?;
    Ok(())
}

fn request_mode(width: u32, height: u32, refresh_hz: u32) -> Result<AmdModeIdentity> {
    validate_request(width, height, refresh_hz)?;
    Ok(AmdModeIdentity {
        timing_standard: MODE_TIMING_STANDARD_CVT,
        possible_standard: 0,
        refresh_rate: refresh_hz as i32,
        width: width as i32,
        height: height as i32,
        detailed_timing: AdlDetailedTiming {
            size: size_of::<AdlDetailedTiming>() as i32,
            ..AdlDetailedTiming::default()
        },
    })
}

fn validate_generated_mode(
    mode: &AmdModeIdentity,
    width: u32,
    height: u32,
    refresh_hz: u32,
) -> Result<()> {
    if mode.timing_standard != MODE_TIMING_STANDARD_CVT
        || mode.width != width as i32
        || mode.height != height as i32
        || mode.refresh_rate != refresh_hz as i32
    {
        bail!(
            "AMD 驱动生成的 CVT mode 与请求不一致: 请求 {width}x{height}@{refresh_hz}Hz，返回 {}x{}@{}Hz standard={}",
            mode.width,
            mode.height,
            mode.refresh_rate,
            mode.timing_standard
        );
    }

    let timing = &mode.detailed_timing;
    if timing.size < size_of::<AdlDetailedTiming>() as i32 {
        bail!(
            "AMD 驱动生成的 detailed timing 结构大小无效: {}",
            timing.size
        );
    }
    if timing.timing_flags & TIMING_FLAG_INTERLACED != 0 {
        bail!("AMD 驱动为渐进扫描请求生成了隔行 timing");
    }
    if timing.h_display != mode.width
        || timing.h_total <= timing.h_display
        || timing.h_sync_start < timing.h_display
        || timing.h_sync_width <= 0
        || timing
            .h_sync_start
            .checked_add(timing.h_sync_width)
            .is_none_or(|sync_end| sync_end > timing.h_total)
    {
        bail!("AMD 驱动生成的水平 timing 无效: {timing:?}");
    }
    if timing.v_display != mode.height
        || timing.v_total <= timing.v_display
        || timing.v_sync_start < timing.v_display
        || timing.v_sync_width <= 0
        || timing
            .v_sync_start
            .checked_add(timing.v_sync_width)
            .is_none_or(|sync_end| sync_end > timing.v_total)
    {
        bail!("AMD 驱动生成的垂直 timing 无效: {timing:?}");
    }
    if timing.pixel_clock <= 0 {
        bail!("AMD 驱动生成的 pixel clock 无效: {}", timing.pixel_clock);
    }
    Ok(())
}

unsafe extern "system" fn adl_alloc(size: i32) -> *mut c_void {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    HeapAlloc(
        GetProcessHeap().unwrap_or_default(),
        HEAP_ZERO_MEMORY,
        size as usize,
    )
}

unsafe fn adl_free(pointer: *mut c_void) {
    if !pointer.is_null() {
        let _ = HeapFree(
            GetProcessHeap().unwrap_or_default(),
            HEAP_FLAGS(0),
            Some(pointer),
        );
    }
}

unsafe fn load_fn<T>(module: HMODULE, name: &'static [u8]) -> Result<T> {
    let proc = GetProcAddress(module, PCSTR(name.as_ptr()))
        .ok_or_else(|| anyhow!("atiadlxx.dll 缺少 {}", symbol_name(name)))?;
    Ok(std::mem::transmute_copy(&proc))
}

fn check(status: i32, operation: &str) -> Result<()> {
    if status == ADL_OK {
        Ok(())
    } else {
        bail!("{operation} 返回错误码 {status}")
    }
}

fn positive_u32(name: &str, value: i32) -> Result<u32> {
    if value <= 0 {
        bail!("AMD {name} 无效: {value}");
    }
    Ok(value as u32)
}

fn c_string(value: &[c_char; ADL_MAX_PATH]) -> String {
    let bytes = value
        .iter()
        .map(|byte| *byte as u8)
        .take_while(|byte| *byte != 0)
        .collect::<Vec<_>>();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn symbol_name(name: &[u8]) -> String {
    String::from_utf8_lossy(name.strip_suffix(&[0]).unwrap_or(name)).into_owned()
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdapterInfo {
    size: i32,
    adapter_index: i32,
    udid: [c_char; ADL_MAX_PATH],
    bus_number: i32,
    device_number: i32,
    function_number: i32,
    vendor_id: i32,
    adapter_name: [c_char; ADL_MAX_PATH],
    display_name: [c_char; ADL_MAX_PATH],
    present: i32,
    exist: i32,
    driver_path: [c_char; ADL_MAX_PATH],
    driver_path_ext: [c_char; ADL_MAX_PATH],
    pnp_string: [c_char; ADL_MAX_PATH],
    os_display_index: i32,
}

impl Default for AdapterInfo {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AdlDisplayId {
    logical_index: i32,
    physical_index: i32,
    logical_adapter_index: i32,
    physical_adapter_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdlDisplayInfo {
    id: AdlDisplayId,
    controller_index: i32,
    display_name: [c_char; ADL_MAX_PATH],
    manufacturer_name: [c_char; ADL_MAX_PATH],
    display_type: i32,
    output_type: i32,
    connector: i32,
    info_mask: i32,
    info_value: i32,
}

impl Default for AdlDisplayInfo {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct AdlDetailedTiming {
    size: i32,
    timing_flags: i32,
    h_total: i32,
    h_display: i32,
    h_sync_start: i32,
    h_sync_width: i32,
    v_total: i32,
    v_display: i32,
    v_sync_start: i32,
    v_sync_width: i32,
    pixel_clock: i32,
    h_overscan_right: i16,
    h_overscan_left: i16,
    v_overscan_bottom: i16,
    v_overscan_top: i16,
    overscan_8b: i16,
    overscan_gr: i16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AmdModeIdentity {
    timing_standard: i32,
    possible_standard: i32,
    refresh_rate: i32,
    width: i32,
    height: i32,
    detailed_timing: AdlDetailedTiming,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AdlDisplayModeX2 {
    width: i32,
    height: i32,
    scan_type: i32,
    refresh_rate: i32,
    timing_standard: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_adl_structure_layouts_match() {
        assert_eq!(size_of::<AdapterInfo>(), 1572);
        assert_eq!(size_of::<AdlDisplayId>(), 16);
        assert_eq!(size_of::<AdlDisplayInfo>(), 552);
        assert_eq!(size_of::<AdlDetailedTiming>(), 56);
        assert_eq!(size_of::<AmdModeIdentity>(), 76);
        assert_eq!(size_of::<AdlDisplayModeX2>(), 20);
    }

    #[test]
    fn request_initializes_x2_timing_size_for_driver() {
        let mode = request_mode(1440, 1080, 60).unwrap();
        assert_eq!(mode.timing_standard, MODE_TIMING_STANDARD_CVT);
        assert_eq!(mode.width, 1440);
        assert_eq!(mode.height, 1080);
        assert_eq!(mode.refresh_rate, 60);
        assert_eq!(
            mode.detailed_timing.size,
            size_of::<AdlDetailedTiming>() as i32
        );
        assert_eq!(
            mode.detailed_timing,
            AdlDetailedTiming {
                size: size_of::<AdlDetailedTiming>() as i32,
                ..AdlDetailedTiming::default()
            }
        );
    }

    #[test]
    #[ignore = "requires an AMD primary display and reads the installed driver"]
    fn primary_display_read_only_probe() {
        let adl = AmdAdl::load().expect("load AMD ADL2");
        let target = adl
            .primary_target(r"\\.\DISPLAY1")
            .expect("map Windows primary display to AMD ADL2");
        let modes = adl
            .enumerate_modes(&target)
            .expect("enumerate AMD timing overrides");
        eprintln!("target={target:?}, modes={modes:#?}");
    }

    #[test]
    #[ignore = "reads all AMD adapter/display identities without changing driver state"]
    fn adapter_display_mapping_read_only_probe() {
        let adl = AmdAdl::load().expect("load AMD ADL2");
        unsafe {
            let mut count = 0;
            check(
                (adl.adapter_number)(adl.context, &mut count),
                "ADL2_Adapter_NumberOfAdapters_Get",
            )
            .expect("enumerate AMD adapters");
            let mut adapters = vec![AdapterInfo::default(); count as usize];
            for adapter in &mut adapters {
                adapter.size = size_of::<AdapterInfo>() as i32;
            }
            check(
                (adl.adapter_info)(
                    adl.context,
                    adapters.as_mut_ptr(),
                    i32::try_from(adapters.len() * size_of::<AdapterInfo>()).unwrap(),
                ),
                "ADL2_Adapter_AdapterInfo_Get",
            )
            .expect("read AMD adapter identities");

            for adapter in adapters {
                eprintln!(
                    "adapter index={} present={} exist={} display_name={:?} adapter_name={:?} BDF={}:{}:{} os_display_index={} pnp={:?} udid={:?}",
                    adapter.adapter_index,
                    adapter.present,
                    adapter.exist,
                    c_string(&adapter.display_name),
                    c_string(&adapter.adapter_name),
                    adapter.bus_number,
                    adapter.device_number,
                    adapter.function_number,
                    adapter.os_display_index,
                    c_string(&adapter.pnp_string),
                    c_string(&adapter.udid),
                );

                let mut display_count = 0;
                let mut display_ptr = std::ptr::null_mut();
                let status = (adl.display_info)(
                    adl.context,
                    adapter.adapter_index,
                    &mut display_count,
                    &mut display_ptr,
                    1,
                );
                eprintln!(
                    "  display_info status={status} count={display_count} pointer_null={}",
                    display_ptr.is_null()
                );
                if status == ADL_OK && display_count > 0 && !display_ptr.is_null() {
                    for display in slice::from_raw_parts(display_ptr, display_count as usize) {
                        eprintln!(
                            "  display id={:?} controller={} name={:?} manufacturer={:?} info_mask={:#x} info_value={:#x}",
                            display.id,
                            display.controller_index,
                            c_string(&display.display_name),
                            c_string(&display.manufacturer_name),
                            display.info_mask,
                            display.info_value,
                        );
                    }
                }
                if !display_ptr.is_null() {
                    adl_free(display_ptr.cast());
                }
            }
        }
    }

    #[test]
    #[ignore = "queries AMD timing information without changing driver state"]
    fn primary_display_timing_query_probe() {
        let adl = AmdAdl::load().expect("load AMD ADL2");
        let target = adl
            .primary_target(r"\\.\DISPLAY1")
            .expect("map Windows primary display to AMD ADL2");
        let mode = adl
            .generate_mode_info(&target, 1440, 1080, 60)
            .expect("generate complete 1440x1080@60 CVT timing");
        eprintln!("generated={mode:#?}");
    }

    #[test]
    #[ignore = "creates and deletes an AMD timing override without explicit flush"]
    fn primary_display_immediate_persistence_probe() {
        let raw = {
            let adl = AmdAdl::load().expect("load AMD ADL2 for create");
            let target = adl
                .primary_target(r"\\.\DISPLAY1")
                .expect("map Windows primary display for create");
            let before = adl
                .enumerate_modes(&target)
                .expect("enumerate before create");
            assert!(
                !before
                    .iter()
                    .any(|mode| mode.matches_request(1440, 1080, 60)),
                "probe mode already exists; refusing to take ownership"
            );
            let mut raw = adl
                .generate_mode_info(&target, 1440, 1080, 60)
                .expect("generate complete CVT timing");
            let status = unsafe {
                (adl.mode_timing_set)(
                    adl.context,
                    target.adapter_index,
                    target.display_index,
                    &mut raw,
                    1,
                )
            };
            check(status, "ADL2_Display_ModeTimingOverrideX2_Set").expect("create without flush");
            raw
        };

        let (after_create, delete_status) = {
            let adl = AmdAdl::load().expect("load AMD ADL2 after create");
            let target = adl
                .primary_target(r"\\.\DISPLAY1")
                .expect("map Windows primary display after create");
            let after_create = adl.enumerate_modes(&target);
            let mut mode = AdlDisplayModeX2 {
                width: raw.width,
                height: raw.height,
                scan_type: raw.detailed_timing.timing_flags & TIMING_FLAG_INTERLACED,
                refresh_rate: raw.refresh_rate,
                timing_standard: raw.timing_standard,
            };
            let delete_status = unsafe {
                (adl.mode_timing_delete)(
                    adl.context,
                    target.adapter_index,
                    target.display_id,
                    &mut mode,
                    1,
                )
            };
            (after_create, delete_status)
        };

        let after_delete = {
            let adl = AmdAdl::load().expect("load AMD ADL2 after delete");
            let target = adl
                .primary_target(r"\\.\DISPLAY1")
                .expect("map Windows primary display after delete");
            adl.enumerate_modes(&target)
                .expect("enumerate after delete")
        };

        let after_create = after_create.expect("enumerate after create");
        eprintln!("requested={raw:#?}, after_create={after_create:#?}");
        let created = after_create
            .iter()
            .find(|mode| mode.matches_request(1440, 1080, 60))
            .expect("created resolution was not visible from a new ADL context");
        let mut normalized = raw;
        normalized.possible_standard = created.raw.possible_standard;
        assert_eq!(created.raw, normalized);
        assert_ne!(created.raw.possible_standard & MODE_TIMING_STANDARD_CVT, 0);
        check(delete_status, "ADL2_Display_ModeTimingOverride_Delete")
            .expect("delete without flush");
        assert!(!after_delete.iter().any(|mode| mode.raw == raw));
    }

    #[test]
    #[ignore = "creates and deletes an AMD timing override on the primary display"]
    fn primary_display_create_delete_probe() {
        let adl = AmdAdl::load().expect("load AMD ADL2");
        let target = adl
            .primary_target(r"\\.\DISPLAY1")
            .expect("map Windows primary display to AMD ADL2");
        let before = adl
            .enumerate_modes(&target)
            .expect("enumerate before create");
        assert!(
            !before
                .iter()
                .any(|mode| mode.matches_request(1440, 1080, 60)),
            "probe mode already exists; refusing to take ownership"
        );

        let created = adl
            .add_mode(&target, 1440, 1080, 60)
            .expect("create AMD timing override");
        let after_create = adl.enumerate_modes(&target);
        let cleanup = adl.delete_mode(&target, &created);

        let after_create = after_create.expect("enumerate after create");
        assert!(after_create.contains(&created));
        cleanup.expect("delete probe timing override");
        let after_delete = adl
            .enumerate_modes(&target)
            .expect("enumerate after delete");
        assert!(!after_delete.contains(&created));
    }
}
