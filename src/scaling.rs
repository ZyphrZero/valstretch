//! 通过 NVIDIA / AMD 驱动接口读写主显示器缩放设置。
//!
//! NVIDIA 核心全屏缩放使用 NVAPI；控制面板 API（`nvcpl.dll`，由 NVIDIA 控制面板或
//! NVIDIA App 提供，定位见 [`crate::nvcpl`]）负责高级设置以及核心成功后的可选状态同步。
//! AMD 使用 ADL2 映射显示器，再通过官方 ADLX 接口读写设置。两套驱动的选项语义不同，
//! 因此仅在 UI 层按供应商展示，不互相伪映射。
//!
//! 结构体布局严格按 nvapi.h 转录；版本字段 = `sizeof | (ver << 16)`：若大小与驱动不符，
//! NVAPI 会返回 INCOMPATIBLE_STRUCT_VERSION 而非崩溃。

/// NVIDIA 驱动的桌面缩放方式（NVIDIA 控制面板 / NVIDIA App 中的“缩放模式”）。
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

/// 执行缩放的设备（NVIDIA 控制面板 / NVIDIA App 中的“执行缩放的设备”）。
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalingVendor {
    Nvidia,
    Amd,
}

impl ScalingVendor {
    pub const fn ui_index(self) -> i32 {
        match self {
            Self::Nvidia => 1,
            Self::Amd => 2,
        }
    }
}

/// AMD Software: Adrenalin Edition 中的三种缩放模式。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AmdScalingMethod {
    #[default]
    PreserveAspectRatio,
    FullPanel,
    Centered,
}

impl AmdScalingMethod {
    /// AMD 高级设置下拉框顺序：保持纵横比、整个面板、居中。
    pub const fn from_ui_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::PreserveAspectRatio),
            1 => Some(Self::FullPanel),
            2 => Some(Self::Centered),
            _ => None,
        }
    }

    pub const fn ui_index(self) -> i32 {
        match self {
            Self::PreserveAspectRatio => 0,
            Self::FullPanel => 1,
            Self::Centered => 2,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AmdScalingSettings {
    pub method: AmdScalingMethod,
    pub gpu_scaling: bool,
    pub integer_scaling: bool,
    pub hdcp: bool,
}

#[cfg(windows)]
mod imp {
    use super::{
        AmdScalingMethod, AmdScalingSettings, NvidiaScalingSettings, ScalingApplyOutcome,
        ScalingDevice, ScalingMethod, ScalingVendor,
    };
    use crate::amd_adl::{AmdAdl, AmdDisplayTarget};
    use crate::amd_adlx::AmdAdlx;
    use crate::display_target::{self, DisplayTargetProbe, ProbeMapping};
    use crate::nvcpl::NvCplLibrary;
    use anyhow::{anyhow, bail, Context, Result};
    use std::ffi::c_void;

    use windows::core::s;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

    // —— NVAPI 函数 ID（用于 nvapi_QueryInterface）——
    const NVAPI_INITIALIZE: u32 = 0x0150_E828;
    const NVAPI_DISP_GETDISPLAYCONFIG: u32 = 0x11AB_CCF8;
    const NVAPI_DISP_SETDISPLAYCONFIG: u32 = 0x5D8C_F8DE;

    const NVAPI_OK: i32 = 0;
    /// NV_SCALING_GPU_SCALING_TO_NATIVE —— 强制 GPU 全屏拉伸到原生面板。
    const NV_SCALING_GPU_SCALING_TO_NATIVE: i32 = 2;

    // NVIDIA 控制面板 API 用这些值读写“调整桌面尺寸和位置”里的缩放方式/设备与覆盖开关。
    const NVCPL_SCOPE_DISPLAY: u32 = 1;
    const NVCPL_SETTING_TIMING_SCALING_ADVANCED: u32 = 0x66;
    const NVCPL_SETTING_TIMING_SCALING_OVERRIDE: u32 = 0x67;
    const NVCPL_EXECUTE_COMMIT: u32 = 0x1_0000;
    const NVCPL_OK: i32 = 0;
    const NVCPL_OPERATION_GUIDANCE: &str = "请在 NVIDIA 控制面板确认缩放设置可用；若仍失败，请更新或修复 NVIDIA 显卡驱动及控制面板组件，完成后重启 ValStretch 再试";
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

    struct NvCplSession {
        _module: NvCplLibrary,
        get_setting: NvCplApiGetSettingFn,
        set_setting: NvCplApiSetSettingFn,
        execute: NvCplApiExecuteFn,
        close: NvCplApiCloseFn,
    }

    impl NvCplSession {
        unsafe fn open() -> Result<Self> {
            NvCplLibrary::load_first_usable("NVIDIA 缩放设置", |module| unsafe {
                // 必须先绑定该能力的全部导出，再调用 Init；任一步失败都会让加载器
                // 记录当前候选并继续探测控制面板、注册表和 System32 路径。
                let init: NvCplApiInitFn = module.symbol(s!("NvCplApiInit"), "NvCplApiInit")?;
                let get_setting: NvCplApiGetSettingFn =
                    module.symbol(s!("NvCplApiGetSetting"), "NvCplApiGetSetting")?;
                let set_setting: NvCplApiSetSettingFn =
                    module.symbol(s!("NvCplApiSetSetting"), "NvCplApiSetSetting")?;
                let execute: NvCplApiExecuteFn =
                    module.symbol(s!("NvCplApiExecute"), "NvCplApiExecute")?;
                let close: NvCplApiCloseFn = module.symbol(s!("NvCplApiClose"), "NvCplApiClose")?;

                module.check_init(init(0, std::ptr::null_mut()))?;
                Ok(Self {
                    _module: module,
                    get_setting,
                    set_setting,
                    execute,
                    close,
                })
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
                    bail!(
                        "NvCplApiGetSetting({setting_id:#x}) 返回错误码 {status}。{NVCPL_OPERATION_GUIDANCE}"
                    );
                }

                match value {
                    0 => Ok(false),
                    1 => Ok(true),
                    _ => bail!(
                        "NvCplApiGetSetting({setting_id:#x}) 返回无效布尔值 {value}。{NVCPL_OPERATION_GUIDANCE}"
                    ),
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
                        "NvCplApiGetSetting({NVCPL_SETTING_TIMING_SCALING_ADVANCED:#x}) 返回错误码 {status}。{NVCPL_OPERATION_GUIDANCE}"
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
                    bail!(
                        "NvCplApiSetSetting({setting_id:#x}) 返回错误码 {status}。{NVCPL_OPERATION_GUIDANCE}"
                    );
                }

                let status = (self.execute)(NVCPL_EXECUTE_COMMIT, 0, -1);
                if status != NVCPL_OK {
                    bail!("NvCplApiExecute 返回错误码 {status}。{NVCPL_OPERATION_GUIDANCE}");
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

    fn primary_display_probe() -> Result<DisplayTargetProbe> {
        let primary = display_target::probe_active_display_targets()?
            .into_iter()
            .filter(|target| target.is_primary && target.target_available)
            .collect::<Vec<_>>();
        let [probe] = primary.as_slice() else {
            bail!(
                "Windows 当前应精确存在 1 条可用主显示路径，实际为 {}；请在 Windows 显示设置中确认主显示器后重新打开 ValStretch",
                primary.len()
            );
        };
        Ok(probe.clone())
    }

    fn open_amd_primary() -> Result<(AmdAdl, AmdDisplayTarget)> {
        let probe = primary_display_probe()?;
        display_target::require_amd_display_source(&probe)?;
        let adl = AmdAdl::load().with_context(|| {
            format!(
                "加载 AMD ADL2 失败，主显示器为 {}（{}）；请更新或修复 AMD Software: Adrenalin Edition 驱动，重启 Windows 后重试",
                probe.monitor_friendly_name, probe.gdi_device_name
            )
        })?;
        let target = adl.primary_target(&probe.gdi_device_name).with_context(|| {
            format!(
                "AMD ADL2 无法精确映射主显示器 {}（{}）；请在 Windows 显示设置中确认主显示器，并在 AMD Software 中确认该显示器已启用后重试",
                probe.monitor_friendly_name, probe.gdi_device_name
            )
        })?;
        Ok((adl, target))
    }

    pub fn detect_primary_scaling_vendor() -> Result<ScalingVendor> {
        let probe = primary_display_probe()?;
        match &probe.nvidia_display_id {
            ProbeMapping::Matched(_) => Ok(ScalingVendor::Nvidia),
            ProbeMapping::Failed(nvidia_error) => {
                display_target::require_amd_display_source(&probe).with_context(|| {
                    format!(
                        "主显示器不是可用的 NVIDIA 目标（{nvidia_error}），AMD 显示源验证也失败"
                    )
                })?;
                let adl = AmdAdl::load().with_context(|| {
                    format!(
                        "主显示器 {}（{}）不是可用的 NVIDIA 目标（{nvidia_error}），AMD ADL2 也无法加载；请安装对应显卡的官方驱动并重启 Windows 后重试",
                        probe.monitor_friendly_name, probe.gdi_device_name
                    )
                })?;
                adl.primary_target(&probe.gdi_device_name).with_context(|| {
                    format!(
                        "主显示器 {}（{}）不是可用的 NVIDIA 目标（{nvidia_error}），AMD ADL2 也无法映射该显示器；请确认显示器连接到 NVIDIA 或 AMD 显卡后重试",
                        probe.monitor_friendly_name, probe.gdi_device_name
                    )
                })?;
                Ok(ScalingVendor::Amd)
            }
        }
    }

    pub fn get_primary_amd_scaling_settings() -> Result<AmdScalingSettings> {
        let (adl, target) = open_amd_primary()?;
        let adlx = AmdAdlx::load(&adl, &target)?;
        adlx.scaling_settings().with_context(|| {
            format!(
                "读取 AMD 主显示器 {} 的缩放、整倍缩放或 HDCP 状态失败；请在 AMD Software 的“设置 > 显示器”中确认这些选项可用，更新驱动后重新打开高级设置",
                target.gdi_device_name
            )
        })
    }

    pub fn set_primary_amd_scaling_method(method: AmdScalingMethod) -> Result<()> {
        let (adl, target) = open_amd_primary()?;
        let adlx = AmdAdlx::load(&adl, &target)?;
        adlx.set_scaling_method(method).with_context(|| {
            format!(
                "修改 AMD 主显示器 {} 的缩放模式失败；请在 AMD Software 的“设置 > 显示器”中确认 GPU 缩放可用，关闭占用显示设置的程序后重试",
                target.gdi_device_name
            )
        })
    }

    pub fn set_primary_amd_gpu_scaling(enabled: bool) -> Result<AmdScalingSettings> {
        let (adl, target) = open_amd_primary()?;
        let adlx = AmdAdlx::load(&adl, &target)?;
        adlx.set_gpu_scaling(enabled).with_context(|| {
            format!(
                "修改 AMD 主显示器 {} 的 GPU 缩放失败；请根据后续驱动诊断在 AMD Software 的“设置 > 显示器”中核对实际状态，处理后重新打开高级设置重试",
                target.gdi_device_name
            )
        })
    }

    pub fn set_primary_amd_full_panel_gpu_scaling() -> Result<usize> {
        let (adl, target) = open_amd_primary()?;
        let adlx = AmdAdlx::load(&adl, &target)?;
        adlx.set_full_panel_gpu_scaling().with_context(|| {
            format!(
                "无法把 AMD 主显示器 {} 设置为“GPU 缩放 + 整个面板”；请在 AMD Software 的“设置 > 显示器”中确认 GPU 缩放可用，关闭占用显示设置的程序后重试应用拉伸",
                target.gdi_device_name
            )
        })?;
        Ok(1)
    }

    pub fn set_primary_amd_integer_scaling(enabled: bool) -> Result<()> {
        let (adl, target) = open_amd_primary()?;
        let adlx = AmdAdlx::load(&adl, &target)?;
        adlx.set_integer_scaling(enabled).with_context(|| {
            format!(
                "修改 AMD 主显示器 {} 的整倍缩放失败；请先启用 GPU 缩放，并确认当前分辨率和显示器支持整倍缩放，然后重试",
                target.gdi_device_name
            )
        })
    }

    pub fn set_primary_amd_hdcp(enabled: bool) -> Result<bool> {
        let (adl, target) = open_amd_primary()?;
        let adlx = AmdAdlx::load(&adl, &target)?;
        adlx.set_hdcp(enabled).with_context(|| {
            format!(
                "修改 AMD 主显示器 {} 的 HDCP 支持失败；请确认显示器和连接线支持 HDCP，关闭受保护内容播放程序后重试",
                target.gdi_device_name
            )
        })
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

    /// 把所有显示路径的 GPU 缩放设为全屏，并返回目标数量与可选高级同步警告。
    pub fn set_fullscreen_scaling() -> Result<ScalingApplyOutcome> {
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
                return Ok(ScalingApplyOutcome {
                    targets: 0,
                    warning: None,
                });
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
                return Ok(ScalingApplyOutcome {
                    targets: 0,
                    warning: None,
                });
            }

            // 应用。
            let st = set_config(count, paths.as_mut_ptr(), 0);
            if st != NVAPI_OK {
                bail!("SetDisplayConfig 应用失败（{st}）");
            }

            // 驱动把“全屏幕”和“GPU”作为独立的 advanced scaling setting 保存，
            // NVAPI 的 per-target scaling 不会同步它。该同步是可选增强：NVAPI 已成功时，
            // NvCpl 失败只能作为警告，不能掩盖已经完成的核心缩放。
            let warning = set_primary_fullscreen_gpu_scaling()
                .err()
                .map(|error| error.context("NVIDIA 高级缩放设置（0x66）未更新"));

            Ok(ScalingApplyOutcome {
                targets: changed,
                warning,
            })
        }
    }

    /// 把主显示器的驱动缩放设置明确设为“全屏幕 + GPU”。
    fn set_primary_fullscreen_gpu_scaling() -> Result<()> {
        set_primary_scaling_settings(NvidiaScalingSettings::default())
    }

    /// 写入主 GPU、主显示器的缩放方式与缩放设备。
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

    /// 读取主 GPU、主显示器的缩放方式与缩放设备。
    pub fn get_primary_scaling_settings() -> Result<NvidiaScalingSettings> {
        unsafe {
            let session = NvCplSession::open()?;
            let raw = session.primary_scaling_settings()?;
            let method = ScalingMethod::from_driver_value(raw.scaling_method).ok_or_else(|| {
                anyhow!(
                    "NVIDIA 驱动返回未知缩放模式 {}。{NVCPL_OPERATION_GUIDANCE}",
                    raw.scaling_method
                )
            })?;
            let device = ScalingDevice::from_driver_value(raw.scaling_mode).ok_or_else(|| {
                anyhow!(
                    "NVIDIA 驱动返回未知缩放设备 {}。{NVCPL_OPERATION_GUIDANCE}",
                    raw.scaling_mode
                )
            })?;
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

    /// 读取主显示器的“覆盖由游戏和程序设置的缩放模式”。
    pub fn get_primary_scaling_override() -> Result<bool> {
        unsafe {
            let session = NvCplSession::open()?;
            session.primary_bool_setting(NVCPL_SETTING_TIMING_SCALING_OVERRIDE)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{
        AmdScalingMethod, AmdScalingSettings, NvidiaScalingSettings, ScalingApplyOutcome,
        ScalingVendor,
    };
    use anyhow::{bail, Result};

    pub fn set_fullscreen_scaling() -> Result<ScalingApplyOutcome> {
        Ok(ScalingApplyOutcome {
            targets: 0,
            warning: None,
        })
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

    pub fn detect_primary_scaling_vendor() -> Result<ScalingVendor> {
        bail!("显卡缩放供应商检测仅支持 Windows")
    }

    pub fn get_primary_amd_scaling_settings() -> Result<AmdScalingSettings> {
        bail!("AMD ADL2 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_scaling_method(_method: AmdScalingMethod) -> Result<()> {
        bail!("AMD ADL2 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_gpu_scaling(_enabled: bool) -> Result<AmdScalingSettings> {
        bail!("AMD ADLX 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_full_panel_gpu_scaling() -> Result<usize> {
        bail!("AMD ADL2 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_integer_scaling(_enabled: bool) -> Result<()> {
        bail!("AMD ADL2 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_hdcp(_enabled: bool) -> Result<bool> {
        bail!("AMD ADL2 缩放设置仅支持 Windows")
    }
}

pub use imp::{
    detect_primary_scaling_vendor, get_primary_amd_scaling_settings, get_primary_scaling_override,
    get_primary_scaling_settings, set_fullscreen_scaling, set_primary_amd_full_panel_gpu_scaling,
    set_primary_amd_gpu_scaling, set_primary_amd_hdcp, set_primary_amd_integer_scaling,
    set_primary_amd_scaling_method, set_primary_scaling_override, set_primary_scaling_settings,
};

/// NVIDIA/AMD GPU 全屏缩放调用的底层成功结果。
#[derive(Debug)]
pub struct ScalingApplyOutcome {
    /// NVAPI 或 AMD 后端实际成功设置的显示目标数量。
    pub targets: usize,
    /// 核心缩放已成功，但可选的 NVIDIA advanced setting 同步失败时的警告。
    pub warning: Option<anyhow::Error>,
}

/// GPU 全屏缩放设置的结果，供调用方各自决定如何上报（日志 / 事件）。
///
/// 把成功、成功但有警告、无目标和失败集中在此，避免 main（手动模式）与 monitor
/// （自动模式）重复书写。
#[derive(Debug)]
pub enum ScalingReport {
    /// 成功把 N 个显示目标的缩放设为全屏；warning 表示可选的 advanced setting 未同步。
    Applied {
        targets: usize,
        warning: Option<anyhow::Error>,
    },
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
    match detect_primary_scaling_vendor() {
        Ok(ScalingVendor::Nvidia) => match set_fullscreen_scaling() {
            Ok(outcome) if outcome.targets > 0 => ScalingReport::Applied {
                targets: outcome.targets,
                warning: outcome.warning,
            },
            Ok(_) => ScalingReport::NoTargets,
            Err(error) => ScalingReport::Failed(error),
        },
        Ok(ScalingVendor::Amd) => match set_primary_amd_full_panel_gpu_scaling() {
            Ok(targets) if targets > 0 => ScalingReport::Applied {
                targets,
                warning: None,
            },
            Ok(_) => ScalingReport::NoTargets,
            Err(error) => ScalingReport::Failed(error),
        },
        Err(error) => ScalingReport::Failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applied_report_keeps_core_success_with_optional_warning() {
        let report = ScalingReport::Applied {
            targets: 2,
            warning: Some(anyhow::anyhow!("0x66 未更新")),
        };

        match report {
            ScalingReport::Applied { targets, warning } => {
                assert_eq!(targets, 2);
                assert_eq!(
                    warning.expect("warning should be preserved").to_string(),
                    "0x66 未更新"
                );
            }
            other => panic!("expected applied report, got {other:?}"),
        }
    }

    #[test]
    fn nvidia_core_scaling_downgrades_optional_nvcpl_failure_to_warning() {
        let source = include_str!("scaling.rs");
        let core_start = source
            .find("pub fn set_fullscreen_scaling() -> Result<ScalingApplyOutcome>")
            .expect("missing NVIDIA core scaling function");
        let advanced_start = source[core_start..]
            .find("/// 把主显示器的驱动缩放设置")
            .map(|offset| core_start + offset)
            .expect("missing explicit NVIDIA advanced-settings function");
        let core_source = &source[core_start..advanced_start];

        assert!(core_source.contains("set_config(count, paths.as_mut_ptr(), 0)"));
        assert!(core_source.contains("let warning = set_primary_fullscreen_gpu_scaling()"));
        assert!(core_source.contains(".err()"));
        assert!(core_source.contains("warning,"));
        assert!(!core_source.contains("set_primary_fullscreen_gpu_scaling()?"));
    }

    #[test]
    fn nvcpl_advanced_setting_errors_include_recovery_guidance() {
        let source = include_str!("scaling.rs");
        let windows_impl = source
            .split_once("#[cfg(windows)]")
            .expect("missing Windows scaling implementation")
            .1
            .split_once("#[cfg(not(windows))]")
            .expect("missing non-Windows scaling implementation")
            .0;

        assert!(windows_impl.contains("const NVCPL_OPERATION_GUIDANCE: &str"));
        assert!(windows_impl.contains("module.check_init(init(0, std::ptr::null_mut()))?"));
        for operation in [
            "NvCplApiGetSetting",
            "NvCplApiSetSetting",
            "NvCplApiExecute 返回错误码",
        ] {
            assert!(
                windows_impl.contains(operation),
                "missing actionable guidance for {operation}"
            );
        }
        assert!(windows_impl.contains("更新或修复 NVIDIA 显卡驱动及控制面板组件"));
        assert!(windows_impl.contains("完成后重启 ValStretch 再试"));
    }

    #[test]
    fn amd_scaling_method_ui_values_match_adrenalin_order() {
        let cases = [
            (0, AmdScalingMethod::PreserveAspectRatio),
            (1, AmdScalingMethod::FullPanel),
            (2, AmdScalingMethod::Centered),
        ];

        for (ui_index, method) in cases {
            assert_eq!(AmdScalingMethod::from_ui_index(ui_index), Some(method));
            assert_eq!(method.ui_index(), ui_index);
        }
        assert_eq!(AmdScalingMethod::from_ui_index(3), None);
    }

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
    #[ignore = "reads the installed NVIDIA driver scaling settings"]
    fn primary_scaling_settings_read_only_probe() {
        let settings = get_primary_scaling_settings().unwrap();
        println!("primary NVIDIA scaling settings: {settings:?}");
    }
}
