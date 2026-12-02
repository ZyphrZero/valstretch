//! 通过 NVIDIA / AMD 驱动接口读写主显示器缩放设置。
//!
//! NVIDIA 通过控制面板 API（`nvcpl.dll`，定位见 [`crate::nvcpl`]）读写缩放模式、
//! 缩放设备与覆盖开关；AMD 使用 ADL2 映射显示器后再通过官方 ADLX 接口读写设置。
//! 两套驱动的选项语义不同，仅在 UI 层按供应商展示，不互相伪映射。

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
        AmdScalingMethod, AmdScalingSettings, NvidiaScalingSettings, ScalingDevice, ScalingMethod,
        ScalingVendor,
    };
    use crate::amd_adl::{AmdAdl, AmdDisplayTarget};
    use crate::amd_adlx::AmdAdlx;
    use crate::display_target::{self, DisplayTargetProbe, ProbeMapping};
    use crate::nvcpl::NvCplLibrary;
    use anyhow::{anyhow, bail, Context, Result};
    use std::ffi::c_void;

    use windows::core::s;

    // NVIDIA 控制面板 API 用于读写“调整桌面尺寸和位置”中的缩放方式、缩放设备与覆盖开关。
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
    use super::{AmdScalingMethod, AmdScalingSettings, NvidiaScalingSettings, ScalingVendor};
    use anyhow::{bail, Result};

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
        bail!("AMD ADLX 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_scaling_method(_method: AmdScalingMethod) -> Result<()> {
        bail!("AMD ADLX 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_gpu_scaling(_enabled: bool) -> Result<AmdScalingSettings> {
        bail!("AMD ADLX 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_integer_scaling(_enabled: bool) -> Result<()> {
        bail!("AMD ADLX 缩放设置仅支持 Windows")
    }

    pub fn set_primary_amd_hdcp(_enabled: bool) -> Result<bool> {
        bail!("AMD ADLX 缩放设置仅支持 Windows")
    }
}

pub use imp::{
    detect_primary_scaling_vendor, get_primary_amd_scaling_settings, get_primary_scaling_override,
    get_primary_scaling_settings, set_primary_amd_gpu_scaling, set_primary_amd_hdcp,
    set_primary_amd_integer_scaling, set_primary_amd_scaling_method, set_primary_scaling_override,
    set_primary_scaling_settings,
};

#[cfg(test)]
mod tests {
    use super::*;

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
