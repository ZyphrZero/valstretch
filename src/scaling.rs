//! 通过 NVIDIA 驱动接口设置 GPU 全屏缩放与游戏缩放模式覆盖。
//!
//! 仅 NVIDIA 显卡有效。整个过程出错（找不到 nvapi64.dll / 非 NVIDIA / 接口为空 / 结构体
//! 版本不符）都会返回 `Err`，由调用方记录日志即可，不会影响主流程。
//!
//! 结构体布局严格按 nvapi.h 转录；版本字段 = `sizeof | (ver << 16)`：若大小与驱动不符，
//! NVAPI 会返回 INCOMPATIBLE_STRUCT_VERSION 而非崩溃。

/// NVIDIA App 的桌面缩放方式。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ScalingMethod {
    #[default]
    Fullscreen,
    AspectRatio,
    NoScaling,
    IntegerScaling,
}

impl ScalingMethod {
    /// 高级设置下拉框顺序：纵横比、无缩放、全屏幕、整数缩放。
    pub const fn from_ui_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::AspectRatio),
            1 => Some(Self::NoScaling),
            2 => Some(Self::Fullscreen),
            3 => Some(Self::IntegerScaling),
            _ => None,
        }
    }

    pub const fn ui_index(self) -> i32 {
        match self {
            Self::AspectRatio => 0,
            Self::NoScaling => 1,
            Self::Fullscreen => 2,
            Self::IntegerScaling => 3,
        }
    }

    const fn from_driver_value(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Fullscreen),
            2 => Some(Self::AspectRatio),
            3 => Some(Self::NoScaling),
            4 => Some(Self::IntegerScaling),
            _ => None,
        }
    }

    const fn driver_value(self) -> u32 {
        match self {
            Self::Fullscreen => 1,
            Self::AspectRatio => 2,
            Self::NoScaling => 3,
            Self::IntegerScaling => 4,
        }
    }
}

/// NVIDIA App 中执行缩放的设备。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ScalingDevice {
    #[default]
    Gpu,
    Display,
}

impl ScalingDevice {
    /// 高级设置下拉框顺序：GPU、屏幕。
    pub const fn from_ui_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::Gpu),
            1 => Some(Self::Display),
            _ => None,
        }
    }

    pub const fn ui_index(self) -> i32 {
        match self {
            Self::Gpu => 0,
            Self::Display => 1,
        }
    }

    const fn from_driver_value(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Gpu),
            2 => Some(Self::Display),
            _ => None,
        }
    }

    const fn driver_value(self) -> u32 {
        match self {
            Self::Gpu => 1,
            Self::Display => 2,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NvidiaScalingSettings {
    pub method: ScalingMethod,
    pub device: ScalingDevice,
}

#[cfg(windows)]
mod imp {
    use super::{NvidiaScalingSettings, ScalingDevice, ScalingMethod};
    use anyhow::{anyhow, bail, Result};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{s, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryA, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    // —— NVAPI 函数 ID（用于 nvapi_QueryInterface）——
    const NVAPI_INITIALIZE: u32 = 0x0150_E828;
    const NVAPI_DISP_GETDISPLAYCONFIG: u32 = 0x11AB_CCF8;
    const NVAPI_DISP_SETDISPLAYCONFIG: u32 = 0x5D8C_F8DE;

    const NVAPI_OK: i32 = 0;
    /// NV_SCALING_GPU_SCALING_TO_NATIVE —— 强制 GPU 全屏拉伸到原生面板。
    const NV_SCALING_GPU_SCALING_TO_NATIVE: i32 = 2;

    // NVIDIA App 的 NvCpl 插件使用这些值切换“覆盖由游戏和程序设置的缩放模式”。
    const NVCPL_SCOPE_DISPLAY: u32 = 1;
    const NVCPL_SETTING_TIMING_SCALING_ADVANCED: u32 = 0x66;
    const NVCPL_SETTING_TIMING_SCALING_OVERRIDE: u32 = 0x67;
    const NVCPL_EXECUTE_COMMIT: u32 = 0x1_0000;
    const NVCPL_OK: i32 = 0;
    #[repr(C)]
    struct NvCplDisplayAddress {
        gpu_index: u32,
        display_index: u32,
    }

    #[repr(C)]
    struct NvCplScalingSettings {
        scaling_method: u32,
        scaling_mode: u32,
    }

    type NvCplApiInitFn = unsafe extern "C" fn(u32, *mut c_void) -> i32;
    type NvCplApiGetSettingFn =
        unsafe extern "C" fn(u32, *mut NvCplDisplayAddress, u32, *mut c_void, usize) -> i32;
    type NvCplApiSetSettingFn =
        unsafe extern "C" fn(u32, *mut NvCplDisplayAddress, u32, *mut c_void, usize) -> i32;
    type NvCplApiExecuteFn = unsafe extern "C" fn(u32, u32, i32) -> i32;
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
        get_setting: NvCplApiGetSettingFn,
        set_setting: NvCplApiSetSettingFn,
        execute: NvCplApiExecuteFn,
        close: NvCplApiCloseFn,
    }

    impl NvCplSession {
        unsafe fn open() -> Result<Self> {
            let program_files = std::env::var_os("ProgramFiles")
                .ok_or_else(|| anyhow!("ProgramFiles 环境变量不存在"))?;
            let dll_path = std::path::PathBuf::from(program_files)
                .join("NVIDIA Corporation")
                .join("NVIDIA App")
                .join("NvCpl")
                .join("nvcpl.dll");
            let wide_path: Vec<u16> = dll_path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let module = NvCplModule(
                LoadLibraryExW(
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .map_err(|e| anyhow!("加载 {} 失败: {e}", dll_path.display()))?,
            );

            let init: NvCplApiInitFn = std::mem::transmute(
                GetProcAddress(module.0, s!("NvCplApiInit"))
                    .ok_or_else(|| anyhow!("nvcpl.dll 缺少 NvCplApiInit"))?,
            );
            let get_setting: NvCplApiGetSettingFn = std::mem::transmute(
                GetProcAddress(module.0, s!("NvCplApiGetSetting"))
                    .ok_or_else(|| anyhow!("nvcpl.dll 缺少 NvCplApiGetSetting"))?,
            );
            let set_setting: NvCplApiSetSettingFn = std::mem::transmute(
                GetProcAddress(module.0, s!("NvCplApiSetSetting"))
                    .ok_or_else(|| anyhow!("nvcpl.dll 缺少 NvCplApiSetSetting"))?,
            );
            let execute: NvCplApiExecuteFn = std::mem::transmute(
                GetProcAddress(module.0, s!("NvCplApiExecute"))
                    .ok_or_else(|| anyhow!("nvcpl.dll 缺少 NvCplApiExecute"))?,
            );
            let close: NvCplApiCloseFn = std::mem::transmute(
                GetProcAddress(module.0, s!("NvCplApiClose"))
                    .ok_or_else(|| anyhow!("nvcpl.dll 缺少 NvCplApiClose"))?,
            );

            let status = init(0, std::ptr::null_mut());
            if status != NVCPL_OK {
                bail!("NvCplApiInit 返回错误码 {status}");
            }

            Ok(Self {
                _module: module,
                get_setting,
                set_setting,
                execute,
                close,
            })
        }

        fn primary_bool_setting(&self, setting_id: u32) -> Result<bool> {
            unsafe {
                let mut address = NvCplDisplayAddress {
                    gpu_index: 0,
                    display_index: 0,
                };
                let mut value = 0u8;
                let status = (self.get_setting)(
                    NVCPL_SCOPE_DISPLAY,
                    &mut address,
                    setting_id,
                    (&mut value as *mut u8).cast(),
                    std::mem::size_of::<u8>(),
                );
                if status != NVCPL_OK {
                    bail!("NvCplApiGetSetting({setting_id:#x}) 返回错误码 {status}");
                }

                match value {
                    0 => Ok(false),
                    1 => Ok(true),
                    _ => bail!("NvCplApiGetSetting({setting_id:#x}) 返回无效布尔值 {value}"),
                }
            }
        }

        fn primary_scaling_settings(&self) -> Result<NvCplScalingSettings> {
            unsafe {
                let mut address = NvCplDisplayAddress {
                    gpu_index: 0,
                    display_index: 0,
                };
                let mut value = NvCplScalingSettings {
                    scaling_method: 0,
                    scaling_mode: 0,
                };
                let status = (self.get_setting)(
                    NVCPL_SCOPE_DISPLAY,
                    &mut address,
                    NVCPL_SETTING_TIMING_SCALING_ADVANCED,
                    (&mut value as *mut NvCplScalingSettings).cast(),
                    std::mem::size_of::<NvCplScalingSettings>(),
                );
                if status != NVCPL_OK {
                    bail!(
                        "NvCplApiGetSetting({NVCPL_SETTING_TIMING_SCALING_ADVANCED:#x}) 返回错误码 {status}"
                    );
                }
                Ok(value)
            }
        }

        fn apply_primary_setting<T>(&self, setting_id: u32, value: &mut T) -> Result<()> {
            unsafe {
                let mut address = NvCplDisplayAddress {
                    gpu_index: 0,
                    display_index: 0,
                };
                let status = (self.set_setting)(
                    NVCPL_SCOPE_DISPLAY,
                    &mut address,
                    setting_id,
                    (value as *mut T).cast(),
                    std::mem::size_of::<T>(),
                );
                if status != NVCPL_OK {
                    bail!("NvCplApiSetSetting({setting_id:#x}) 返回错误码 {status}");
                }

                let status = (self.execute)(NVCPL_EXECUTE_COMMIT, 0, -1);
                if status != NVCPL_OK {
                    bail!("NvCplApiExecute 返回错误码 {status}");
                }

                Ok(())
            }
        }
    }

    impl Drop for NvCplSession {
        fn drop(&mut self) {
            unsafe {
                let _ = (self.close)();
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NvTimingExt {
        flag: u32,
        rr: u16,
        rrx1k: u32,
        aspect: u32,
        rep: u16,
        status: u32,
        name: [u8; 40],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NvTiming {
        h_visible: u16,
        h_border: u16,
        h_front_porch: u16,
        h_sync_width: u16,
        h_total: u16,
        h_sync_pol: u8,
        v_visible: u16,
        v_border: u16,
        v_front_porch: u16,
        v_sync_width: u16,
        v_total: u16,
        v_sync_pol: u8,
        interlaced: u16,
        pclk: u32,
        etc: NvTimingExt,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NvDispcfgAdvTargetInfoV1 {
        version: u32,
        rotation: i32,
        scaling: i32,
        refresh_rate_1k: u32,
        flags: u32, // interlaced:1, primary:1, reserved:30
        connector: i32,
        tv_format: i32,
        timing_override: i32,
        timing: NvTiming,
    }

    #[repr(C)]
    struct NvDispcfgTargetInfoV2 {
        display_id: u32,
        details: *mut NvDispcfgAdvTargetInfoV1,
        target_id: u32,
    }

    #[repr(C)]
    struct NvResolution {
        width: u32,
        height: u32,
        color_depth: u32,
    }

    #[repr(C)]
    struct NvPosition {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct NvDispcfgSourceModeInfoV1 {
        resolution: NvResolution,
        color_format: i32,
        position: NvPosition,
        spanning_orientation: i32,
        flags: u32, // bGDIPrimary:1, bSLIFocus:1, reserved:30
    }

    #[repr(C)]
    struct NvDispcfgPathInfoV2 {
        version: u32,
        source_id: u32, // union { sourceId / reserved_sourceId }
        target_info_count: u32,
        target_info: *mut NvDispcfgTargetInfoV2,
        source_mode_info: *mut NvDispcfgSourceModeInfoV1,
        flags: u32, // IsNonNVIDIAAdapter:1, reserved:31
        os_adapter_id: *mut c_void,
    }

    /// MAKE_NVAPI_VERSION(type, ver) = sizeof(type) | (ver << 16)
    fn make_version<T>(ver: u32) -> u32 {
        (std::mem::size_of::<T>() as u32) | (ver << 16)
    }

    type QueryInterfaceFn = unsafe extern "C" fn(u32) -> *mut c_void;
    type InitializeFn = unsafe extern "C" fn() -> i32;
    type GetDisplayConfigFn = unsafe extern "C" fn(*mut u32, *mut NvDispcfgPathInfoV2) -> i32;
    type SetDisplayConfigFn = unsafe extern "C" fn(u32, *mut NvDispcfgPathInfoV2, u32) -> i32;

    /// 把所有显示路径的 GPU 缩放设为全屏。返回设置的目标（显示器）数量。
    pub fn set_fullscreen_scaling() -> Result<usize> {
        unsafe {
            let lib = LoadLibraryA(s!("nvapi64.dll"))
                .map_err(|e| anyhow!("加载 nvapi64.dll 失败（可能非 NVIDIA 显卡）: {e}"))?;

            let qi = GetProcAddress(lib, s!("nvapi_QueryInterface"))
                .ok_or_else(|| anyhow!("找不到 nvapi_QueryInterface 入口"))?;
            let query: QueryInterfaceFn = std::mem::transmute(qi);

            let init_ptr = query(NVAPI_INITIALIZE);
            if init_ptr.is_null() {
                bail!("NvAPI_Initialize 接口为空");
            }
            let initialize: InitializeFn = std::mem::transmute(init_ptr);
            let st = initialize();
            if st != NVAPI_OK {
                bail!("NvAPI_Initialize 返回错误码 {st}");
            }

            let get_ptr = query(NVAPI_DISP_GETDISPLAYCONFIG);
            let set_ptr = query(NVAPI_DISP_SETDISPLAYCONFIG);
            if get_ptr.is_null() || set_ptr.is_null() {
                bail!("NVAPI DisplayConfig 接口为空");
            }
            let get_config: GetDisplayConfigFn = std::mem::transmute(get_ptr);
            let set_config: SetDisplayConfigFn = std::mem::transmute(set_ptr);

            let path_ver = make_version::<NvDispcfgPathInfoV2>(2);
            let adv_ver = make_version::<NvDispcfgAdvTargetInfoV1>(1);

            // Pass 1：取路径数量。
            let mut count: u32 = 0;
            let st = get_config(&mut count, std::ptr::null_mut());
            if st != NVAPI_OK {
                bail!("GetDisplayConfig 取数量失败（{st}）");
            }
            if count == 0 {
                return Ok(0);
            }

            // 路径数组（按数量一次性分配，地址稳定）。
            let mut paths: Vec<NvDispcfgPathInfoV2> =
                (0..count).map(|_| std::mem::zeroed()).collect();
            for p in paths.iter_mut() {
                p.version = path_ver;
            }

            // Pass 2：取每条路径的 targetInfoCount。
            let st = get_config(&mut count, paths.as_mut_ptr());
            if st != NVAPI_OK {
                bail!("GetDisplayConfig 第二遍失败（{st}）");
            }
            if count as usize > paths.len() {
                bail!(
                    "GetDisplayConfig 返回的路径数量增加: {} > {}",
                    count,
                    paths.len()
                );
            }

            // 为每条路径分配 targetInfo + details + sourceModeInfo（堆缓冲地址稳定）。
            let mut targets_storage: Vec<Vec<NvDispcfgTargetInfoV2>> =
                Vec::with_capacity(count as usize);
            let mut details_storage: Vec<Vec<NvDispcfgAdvTargetInfoV1>> =
                Vec::with_capacity(count as usize);
            let mut source_storage: Vec<NvDispcfgSourceModeInfoV1> =
                Vec::with_capacity(count as usize);

            for path in &mut paths[..count as usize] {
                let tc = path.target_info_count;

                let mut details: Vec<NvDispcfgAdvTargetInfoV1> = (0..tc)
                    .map(|_| {
                        let mut d: NvDispcfgAdvTargetInfoV1 = std::mem::zeroed();
                        d.version = adv_ver;
                        d
                    })
                    .collect();

                let mut targets: Vec<NvDispcfgTargetInfoV2> =
                    (0..tc).map(|_| std::mem::zeroed()).collect();
                for (target, detail) in targets.iter_mut().zip(details.iter_mut()) {
                    target.details = detail;
                }

                path.target_info = targets.as_mut_ptr();

                source_storage.push(std::mem::zeroed());
                path.source_mode_info = source_storage
                    .last_mut()
                    .expect("source mode was just inserted");

                targets_storage.push(targets);
                details_storage.push(details);
            }

            // Pass 3：填充完整配置（含当前 scaling / timing）。
            let st = get_config(&mut count, paths.as_mut_ptr());
            if st != NVAPI_OK {
                bail!("GetDisplayConfig 第三遍失败（{st}）");
            }
            if count as usize > paths.len() {
                bail!(
                    "GetDisplayConfig 返回的路径数量增加: {} > {}",
                    count,
                    paths.len()
                );
            }

            // 把每个目标的缩放改为全屏。
            let mut changed = 0usize;
            for details in details_storage.iter_mut() {
                for d in details.iter_mut() {
                    d.scaling = NV_SCALING_GPU_SCALING_TO_NATIVE;
                    changed += 1;
                }
            }
            if changed == 0 {
                return Ok(0);
            }

            // 应用。
            let st = set_config(count, paths.as_mut_ptr(), 0);
            if st != NVAPI_OK {
                bail!("SetDisplayConfig 应用失败（{st}）");
            }

            // NVIDIA App 把“全屏幕”和“GPU”作为独立的 advanced scaling setting 保存。
            set_primary_fullscreen_gpu_scaling()?;

            Ok(changed)
        }
    }

    /// 把 NVIDIA App 主显示器缩放设置明确设为“全屏幕 + GPU”。
    fn set_primary_fullscreen_gpu_scaling() -> Result<()> {
        set_primary_scaling_settings(NvidiaScalingSettings::default())
    }

    /// 写入 NVIDIA App 主 GPU、主显示器的缩放方式与缩放设备。
    pub fn set_primary_scaling_settings(settings: NvidiaScalingSettings) -> Result<()> {
        unsafe {
            let session = NvCplSession::open()?;
            let mut raw = NvCplScalingSettings {
                scaling_method: settings.method.driver_value(),
                scaling_mode: settings.device.driver_value(),
            };
            session.apply_primary_setting(NVCPL_SETTING_TIMING_SCALING_ADVANCED, &mut raw)
        }
    }

    /// 读取 NVIDIA App 主 GPU、主显示器的缩放方式与缩放设备。
    pub fn get_primary_scaling_settings() -> Result<NvidiaScalingSettings> {
        unsafe {
            let session = NvCplSession::open()?;
            let raw = session.primary_scaling_settings()?;
            let method = ScalingMethod::from_driver_value(raw.scaling_method)
                .ok_or_else(|| anyhow!("NVIDIA App 返回未知缩放模式 {}", raw.scaling_method))?;
            let device = ScalingDevice::from_driver_value(raw.scaling_mode)
                .ok_or_else(|| anyhow!("NVIDIA App 返回未知缩放设备 {}", raw.scaling_mode))?;
            Ok(NvidiaScalingSettings { method, device })
        }
    }

    /// 切换主 NVIDIA GPU、主显示器的“覆盖由游戏和程序设置的缩放模式”。
    pub fn set_primary_scaling_override(enabled: bool) -> Result<()> {
        unsafe {
            let session = NvCplSession::open()?;
            let mut value = u8::from(enabled);
            session.apply_primary_setting(NVCPL_SETTING_TIMING_SCALING_OVERRIDE, &mut value)
        }
    }

    /// 读取 NVIDIA App 主显示器的“覆盖由游戏和程序设置的缩放模式”。
    pub fn get_primary_scaling_override() -> Result<bool> {
        unsafe {
            let session = NvCplSession::open()?;
            session.primary_bool_setting(NVCPL_SETTING_TIMING_SCALING_OVERRIDE)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::NvidiaScalingSettings;
    use anyhow::Result;

    pub fn set_fullscreen_scaling() -> Result<usize> {
        Ok(0)
    }

    /// 非 Windows 目标仅用于核心逻辑测试，不执行 NVIDIA 驱动操作。
    pub fn set_primary_scaling_override(_enabled: bool) -> Result<()> {
        Ok(())
    }

    pub fn get_primary_scaling_override() -> Result<bool> {
        Ok(false)
    }

    pub fn set_primary_scaling_settings(_settings: NvidiaScalingSettings) -> Result<()> {
        Ok(())
    }

    pub fn get_primary_scaling_settings() -> Result<NvidiaScalingSettings> {
        Ok(NvidiaScalingSettings::default())
    }
}

pub use imp::{
    get_primary_scaling_override, get_primary_scaling_settings, set_fullscreen_scaling,
    set_primary_scaling_override, set_primary_scaling_settings,
};

/// GPU 全屏缩放设置的结果，供调用方各自决定如何上报（日志 / 事件）。
///
/// 把 `Ok(n>0)/Ok(_)/Err` 三分支集中在此，避免 main（手动模式）与 monitor（自动模式）重复书写。
#[derive(Debug)]
pub enum ScalingReport {
    /// 成功把 N 个显示目标的缩放设为全屏。
    Applied(usize),
    /// 没有可设置的显示目标（调用方可静默跳过）。
    NoTargets,
    /// 设置失败（如非 NVIDIA 显卡 / nvapi64.dll 缺失）。
    Failed(anyhow::Error),
}

impl ScalingReport {
    /// 成功设置时的统一日志文案（Applied 分支使用）。
    pub fn applied_message(n: usize) -> String {
        format!("已将 GPU 缩放设为全屏（{n} 个目标），消除两侧黑边。")
    }
}

/// 设置 GPU 全屏缩放并归类结果。
pub fn apply_fullscreen_scaling() -> ScalingReport {
    match set_fullscreen_scaling() {
        Ok(n) if n > 0 => ScalingReport::Applied(n),
        Ok(_) => ScalingReport::NoTargets,
        Err(e) => ScalingReport::Failed(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_method_ui_and_driver_values_are_explicitly_mapped() {
        let cases = [
            (0, 2, ScalingMethod::AspectRatio),
            (1, 3, ScalingMethod::NoScaling),
            (2, 1, ScalingMethod::Fullscreen),
            (3, 4, ScalingMethod::IntegerScaling),
        ];

        for (ui_index, driver_value, method) in cases {
            assert_eq!(ScalingMethod::from_ui_index(ui_index), Some(method));
            assert_eq!(method.ui_index(), ui_index);
            assert_eq!(ScalingMethod::from_driver_value(driver_value), Some(method));
            assert_eq!(method.driver_value(), driver_value);
        }
        assert_eq!(ScalingMethod::from_ui_index(4), None);
        assert_eq!(ScalingMethod::from_driver_value(0), None);
    }

    #[test]
    fn scaling_device_ui_and_driver_values_are_explicitly_mapped() {
        let cases = [(0, 1, ScalingDevice::Gpu), (1, 2, ScalingDevice::Display)];

        for (ui_index, driver_value, device) in cases {
            assert_eq!(ScalingDevice::from_ui_index(ui_index), Some(device));
            assert_eq!(device.ui_index(), ui_index);
            assert_eq!(ScalingDevice::from_driver_value(driver_value), Some(device));
            assert_eq!(device.driver_value(), driver_value);
        }
        assert_eq!(ScalingDevice::from_ui_index(2), None);
        assert_eq!(ScalingDevice::from_driver_value(0), None);
    }

    #[test]
    fn default_matches_valstretch_fullscreen_gpu_behavior() {
        assert_eq!(
            NvidiaScalingSettings::default(),
            NvidiaScalingSettings {
                method: ScalingMethod::Fullscreen,
                device: ScalingDevice::Gpu,
            }
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "reads the installed NVIDIA App driver settings"]
    fn primary_scaling_settings_read_only_probe() {
        let settings = get_primary_scaling_settings().unwrap();
        println!("primary NVIDIA scaling settings: {settings:?}");
    }
}
