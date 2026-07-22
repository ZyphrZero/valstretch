//! AMD ADLX display-setting bindings.

#![cfg(windows)]

use crate::amd_adl::{AmdAdl, AmdDisplayTarget};
use crate::scaling::{AmdScalingMethod, AmdScalingSettings};
use anyhow::{anyhow, bail, Result};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::{Mutex, MutexGuard};
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

const ADLX_OK: i32 = 0;
const ADLX_ALREADY_ENABLED: i32 = 1;
const ADLX_ALREADY_INITIALIZED: i32 = 2;
const ADLX_NOT_SUPPORTED: i32 = 12;
static ADLX_LOCK: Mutex<()> = Mutex::new(());

type AdlxMemoryFreeFn = unsafe extern "system" fn(*mut *mut c_void);
type AdlxQueryFullVersionFn = unsafe extern "C" fn(*mut u64) -> i32;
type AdlxInitializeWithCallerAdlFn = unsafe extern "C" fn(
    u64,
    *mut *mut AdlxSystem,
    *mut *mut AdlxMapping,
    *mut c_void,
    AdlxMemoryFreeFn,
) -> i32;
type AdlxTerminateFn = unsafe extern "C" fn() -> i32;

type AdlxReleaseDisplayServicesFn = unsafe extern "system" fn(*mut AdlxDisplayServices) -> i32;
type AdlxReleaseDisplayFn = unsafe extern "system" fn(*mut AdlxDisplay) -> i32;
type AdlxReleaseBoolFeatureFn = unsafe extern "system" fn(*mut AdlxBoolFeature) -> i32;
type AdlxReleaseScalingModeFn = unsafe extern "system" fn(*mut AdlxScalingMode) -> i32;
type AdlxGetBoolFeatureFn = unsafe extern "system" fn(
    *mut AdlxDisplayServices,
    *mut AdlxDisplay,
    *mut *mut AdlxBoolFeature,
) -> i32;
type AdlxGetScalingModeFn = unsafe extern "system" fn(
    *mut AdlxDisplayServices,
    *mut AdlxDisplay,
    *mut *mut AdlxScalingMode,
) -> i32;

#[repr(C)]
struct AdlxSystem {
    vtable: *const AdlxSystemVTable,
}

#[repr(C)]
struct AdlxSystemVTable {
    get_hybrid_graphics_type: *const c_void,
    get_gpus: *const c_void,
    query_interface: *const c_void,
    get_display_services:
        unsafe extern "system" fn(*mut AdlxSystem, *mut *mut AdlxDisplayServices) -> i32,
    get_desktop_services: *const c_void,
    get_gpus_changed_handling: *const c_void,
    enable_log: *const c_void,
    get_3d_settings_services: *const c_void,
    get_gpu_tuning_services: *const c_void,
    get_performance_monitoring_services: *const c_void,
    total_system_ram: *const c_void,
    get_i2c: *const c_void,
}

#[repr(C)]
struct AdlxMapping {
    vtable: *const AdlxMappingVTable,
}

#[repr(C)]
struct AdlxMappingVTable {
    get_gpu_from_bdf: *const c_void,
    get_gpu_from_adl_adapter_index: *const c_void,
    bdf_from_gpu: *const c_void,
    adl_adapter_index_from_gpu: *const c_void,
    get_display_from_adl_ids: unsafe extern "system" fn(
        *mut AdlxMapping,
        i32,
        i32,
        i32,
        i32,
        i32,
        *mut *mut AdlxDisplay,
    ) -> i32,
    adl_ids_from_display: *const c_void,
    get_desktop_from_adl_ids: *const c_void,
    adl_ids_from_desktop: *const c_void,
}

#[repr(C)]
struct AdlxDisplayServices {
    vtable: *const AdlxDisplayServicesVTable,
}

#[repr(C)]
struct AdlxDisplayServicesVTable {
    acquire: *const c_void,
    release: AdlxReleaseDisplayServicesFn,
    query_interface: *const c_void,
    get_number_of_displays: *const c_void,
    get_displays: *const c_void,
    get_3d_lut: *const c_void,
    get_gamut: *const c_void,
    get_gamma: *const c_void,
    get_display_changed_handling: *const c_void,
    get_free_sync: *const c_void,
    get_virtual_super_resolution: *const c_void,
    get_gpu_scaling: AdlxGetBoolFeatureFn,
    get_scaling_mode: AdlxGetScalingModeFn,
    get_integer_scaling: AdlxGetBoolFeatureFn,
    get_color_depth: *const c_void,
    get_pixel_format: *const c_void,
    get_custom_color: *const c_void,
    get_hdcp: AdlxGetBoolFeatureFn,
    get_custom_resolution: *const c_void,
    get_vari_bright: *const c_void,
}

#[repr(C)]
struct AdlxDisplay {
    vtable: *const AdlxDisplayVTable,
}

#[repr(C)]
struct AdlxDisplayVTable {
    acquire: *const c_void,
    release: AdlxReleaseDisplayFn,
    query_interface: *const c_void,
}

#[repr(C)]
struct AdlxBoolFeature {
    vtable: *const AdlxBoolFeatureVTable,
}

#[repr(C)]
struct AdlxBoolFeatureVTable {
    acquire: *const c_void,
    release: AdlxReleaseBoolFeatureFn,
    query_interface: *const c_void,
    is_supported: unsafe extern "system" fn(*mut AdlxBoolFeature, *mut u8) -> i32,
    is_enabled: unsafe extern "system" fn(*mut AdlxBoolFeature, *mut u8) -> i32,
    set_enabled: unsafe extern "system" fn(*mut AdlxBoolFeature, u8) -> i32,
}

#[repr(C)]
struct AdlxScalingMode {
    vtable: *const AdlxScalingModeVTable,
}

#[repr(C)]
struct AdlxScalingModeVTable {
    acquire: *const c_void,
    release: AdlxReleaseScalingModeFn,
    query_interface: *const c_void,
    is_supported: unsafe extern "system" fn(*mut AdlxScalingMode, *mut u8) -> i32,
    get_mode: unsafe extern "system" fn(*mut AdlxScalingMode, *mut i32) -> i32,
    set_mode: unsafe extern "system" fn(*mut AdlxScalingMode, i32) -> i32,
}

pub(crate) struct AmdAdlx<'a> {
    module: HMODULE,
    terminate: AdlxTerminateFn,
    display_services: *mut AdlxDisplayServices,
    display: *mut AdlxDisplay,
    display_name: String,
    _lock: MutexGuard<'static, ()>,
    _adl: PhantomData<&'a AmdAdl>,
}

impl<'a> AmdAdlx<'a> {
    pub(crate) fn load(adl: &'a AmdAdl, target: &AmdDisplayTarget) -> Result<Self> {
        let lock = ADLX_LOCK
            .lock()
            .map_err(|_| anyhow!("AMD ADLX 全局锁已损坏；请重启 ValStretch 后重试"))?;
        unsafe {
            let dll = "amdadlx64.dll"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<_>>();
            let module = LoadLibraryExW(PCWSTR(dll.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map_err(|error| anyhow!("加载 amdadlx64.dll 失败: {error}"))?;
            let result = (|| -> Result<Self> {
                let query_full_version: AdlxQueryFullVersionFn =
                    load_fn(module, b"ADLXQueryFullVersion\0")?;
                let initialize: AdlxInitializeWithCallerAdlFn =
                    load_fn(module, b"ADLXInitializeWithCallerAdl\0")?;
                let terminate: AdlxTerminateFn = load_fn(module, b"ADLXTerminate\0")?;

                let mut full_version = 0;
                adlx_check(
                    query_full_version(&mut full_version),
                    "ADLXQueryFullVersion",
                )?;
                let mut system = std::ptr::null_mut();
                let mut mapping = std::ptr::null_mut();
                adlx_check(
                    initialize(
                        full_version,
                        &mut system,
                        &mut mapping,
                        adl.context(),
                        AmdAdl::free_memory_for_adlx,
                    ),
                    "ADLXInitializeWithCallerAdl",
                )?;

                let initialized = AdlxInitialization {
                    module,
                    terminate,
                    system,
                    mapping,
                    display_services: std::ptr::null_mut(),
                    display: std::ptr::null_mut(),
                };
                initialized.finish(target, lock)
            })();
            if result.is_err() {
                let _ = FreeLibrary(module);
            }
            result
        }
    }

    pub(crate) fn scaling_settings(&self) -> Result<AmdScalingSettings> {
        let gpu_scaling =
            self.read_bool_feature(self.services_vtable()?.get_gpu_scaling, "GPU 缩放")?;
        let method = self.read_scaling_method()?;
        let integer_scaling = self.read_integer_scaling(gpu_scaling)?;
        let hdcp = self.read_bool_feature(self.services_vtable()?.get_hdcp, "HDCP")?;

        Ok(AmdScalingSettings {
            method,
            gpu_scaling,
            integer_scaling,
            hdcp,
        })
    }

    pub(crate) fn set_gpu_scaling(&self, enabled: bool) -> Result<AmdScalingSettings> {
        let previous = self.scaling_settings()?;
        if previous.gpu_scaling == enabled {
            return Ok(previous);
        }

        let write_status = self.set_gpu_scaling_raw(enabled)?;

        let commit = (|| {
            let actual = self.scaling_settings()?;
            if actual.gpu_scaling != enabled {
                bail!(gpu_scaling_write_rejected_message(
                    &self.display_name,
                    write_status,
                    enabled,
                    actual.gpu_scaling,
                ));
            }
            if !enabled && actual.integer_scaling {
                bail!(
                    "ADLX 在 GPU 缩放关闭后仍报告主显示器 {} 的整倍缩放处于开启状态",
                    self.display_name
                );
            }
            Ok(actual)
        })();

        if let Err(error) = commit {
            let rollback_result = self
                .set_gpu_scaling_raw(previous.gpu_scaling)
                .and_then(|_| {
                    if previous.gpu_scaling {
                        self.set_integer_scaling_raw(previous.integer_scaling)
                    } else {
                        Ok(())
                    }
                })
                .and_then(|()| {
                    let actual = self.scaling_settings()?;
                    if actual != previous {
                        bail!(
                            "恢复后重新读取主显示器 {} 的 AMD 显示设置得到 {actual:?}，原值为 {previous:?}",
                            self.display_name
                        );
                    }
                    Ok(())
                });
            return match rollback_result {
                Ok(()) => {
                    Err(error
                        .context("AMD 驱动未接受 GPU 缩放状态变更，已确认主显示器保持操作前状态"))
                }
                Err(rollback_error) => Err(error.context(format!(
                    "AMD 驱动未接受 GPU 缩放状态变更，恢复操作前状态也失败: {rollback_error:#}"
                ))),
            };
        }

        commit
    }

    pub(crate) fn set_scaling_method(&self, method: AmdScalingMethod) -> Result<()> {
        let previous = self.read_scaling_method()?;
        self.set_scaling_method_raw(method)?;
        self.finish_verified_change(
            "缩放模式",
            previous,
            method,
            |adlx| adlx.read_scaling_method(),
            |adlx, value| adlx.set_scaling_method_raw(value),
        )
    }

    pub(crate) fn set_integer_scaling(&self, enabled: bool) -> Result<()> {
        let gpu_scaling = self.read_gpu_scaling()?;
        if !gpu_scaling {
            if enabled {
                bail!("ADLX 要求先启用 GPU 缩放，才能启用整倍缩放");
            }
            return Ok(());
        }

        let previous = self.read_integer_scaling(true)?;
        self.set_integer_scaling_raw(enabled)?;
        self.finish_verified_change(
            "整倍缩放",
            previous,
            enabled,
            |adlx| adlx.read_integer_scaling(true),
            |adlx, value| adlx.set_integer_scaling_raw(value),
        )
    }

    pub(crate) fn set_hdcp(&self, enabled: bool) -> Result<bool> {
        let previous = self.read_hdcp()?;
        self.set_hdcp_raw(enabled)?;
        self.finish_verified_change(
            "HDCP",
            previous,
            enabled,
            |adlx| adlx.read_hdcp(),
            |adlx, value| adlx.set_hdcp_raw(value),
        )?;
        Ok(false)
    }

    pub(crate) fn set_full_panel_gpu_scaling(&self) -> Result<()> {
        let previous_gpu_scaling = self.read_gpu_scaling()?;
        let previous_method = self.read_scaling_method()?;
        self.set_gpu_scaling_raw(true)?;
        if let Err(error) = self.set_scaling_method_raw(AmdScalingMethod::FullPanel) {
            let rollback = self.set_gpu_scaling_raw(previous_gpu_scaling).map(|_| ());
            return match rollback {
                Ok(()) => Err(error.context("设置 AMD 整个面板模式失败，已恢复 GPU 缩放原值")),
                Err(rollback_error) => Err(error.context(format!(
                    "设置 AMD 整个面板模式失败，恢复 GPU 缩放原值也失败: {rollback_error:#}"
                ))),
            };
        }

        self.finish_verified_change(
            "GPU 缩放 / 整个面板",
            (previous_gpu_scaling, previous_method),
            (true, AmdScalingMethod::FullPanel),
            |adlx| Ok((adlx.read_gpu_scaling()?, adlx.read_scaling_method()?)),
            |adlx, (gpu_scaling, method)| {
                adlx.set_scaling_method_raw(method)?;
                adlx.set_gpu_scaling_raw(gpu_scaling).map(|_| ())
            },
        )
    }

    fn services_vtable(&self) -> Result<&AdlxDisplayServicesVTable> {
        unsafe {
            self.display_services
                .as_ref()
                .and_then(|services| services.vtable.as_ref())
                .ok_or_else(|| anyhow!("ADLX 显示服务 vtable 为空"))
        }
    }

    fn read_gpu_scaling(&self) -> Result<bool> {
        self.read_bool_feature(self.services_vtable()?.get_gpu_scaling, "GPU 缩放")
    }

    fn read_hdcp(&self) -> Result<bool> {
        self.read_bool_feature(self.services_vtable()?.get_hdcp, "HDCP")
    }

    fn read_bool_feature(&self, getter: AdlxGetBoolFeatureFn, name: &str) -> Result<bool> {
        let feature = BoolFeature::open(self, getter, name)?;
        feature.require_supported(name)?;
        feature.enabled(name)
    }

    fn read_integer_scaling(&self, gpu_scaling: bool) -> Result<bool> {
        let getter = self.services_vtable()?.get_integer_scaling;
        match BoolFeature::open(self, getter, "整倍缩放") {
            Ok(feature) => {
                let supported = feature.supported("整倍缩放")?;
                if supported {
                    feature.enabled("整倍缩放")
                } else if !gpu_scaling {
                    // ADLX defines integer scaling as unsupported whenever GPU scaling is disabled.
                    Ok(false)
                } else {
                    bail!("ADLX 报告主显示器 {} 不支持整倍缩放", self.display_name)
                }
            }
            Err(error) if !gpu_scaling && adlx_error_code(&error) == Some(ADLX_NOT_SUPPORTED) => {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn read_scaling_method(&self) -> Result<AmdScalingMethod> {
        let feature = ScalingModeFeature::open(self)?;
        feature.require_supported()?;
        feature.mode()
    }

    fn set_gpu_scaling_raw(&self, enabled: bool) -> Result<i32> {
        let feature = BoolFeature::open(self, self.services_vtable()?.get_gpu_scaling, "GPU 缩放")?;
        feature.require_supported("GPU 缩放")?;
        feature.set_enabled("GPU 缩放", enabled)
    }

    fn set_integer_scaling_raw(&self, enabled: bool) -> Result<()> {
        let feature = BoolFeature::open(
            self,
            self.services_vtable()?.get_integer_scaling,
            "整倍缩放",
        )?;
        feature.require_supported("整倍缩放")?;
        feature.set_enabled("整倍缩放", enabled).map(|_| ())
    }

    fn set_hdcp_raw(&self, enabled: bool) -> Result<()> {
        let feature = BoolFeature::open(self, self.services_vtable()?.get_hdcp, "HDCP")?;
        feature.require_supported("HDCP")?;
        feature.set_enabled("HDCP", enabled).map(|_| ())
    }

    fn set_scaling_method_raw(&self, method: AmdScalingMethod) -> Result<()> {
        let feature = ScalingModeFeature::open(self)?;
        feature.require_supported()?;
        feature.set_mode(method)
    }

    fn finish_verified_change<T, Read, Rollback>(
        &self,
        setting_name: &str,
        previous: T,
        expected: T,
        read: Read,
        rollback: Rollback,
    ) -> Result<()>
    where
        T: Copy + std::fmt::Debug + PartialEq,
        Read: Fn(&Self) -> Result<T>,
        Rollback: Fn(&Self, T) -> Result<()>,
    {
        let commit = (|| {
            let actual = read(self)?;
            if actual != expected {
                bail!(
                    "ADLX 写入成功后重新读取主显示器 {} 的 {setting_name} 得到 {actual:?}，预期 {expected:?}",
                    self.display_name
                );
            }
            Ok(())
        })();
        if let Err(error) = commit {
            let rollback_result = rollback(self, previous).and_then(|()| {
                let actual = read(self)?;
                if actual != previous {
                    bail!(
                        "恢复后重新读取主显示器 {} 的 {setting_name} 得到 {actual:?}，原值为 {previous:?}",
                        self.display_name
                    );
                }
                Ok(())
            });
            return match rollback_result {
                Ok(()) => Err(error.context(format!(
                    "AMD {setting_name} 写入未通过持久化验证，已恢复原值"
                ))),
                Err(rollback_error) => Err(error.context(format!(
                    "AMD {setting_name} 写入未通过持久化验证，恢复原值也失败: {rollback_error:#}"
                ))),
            };
        }
        Ok(())
    }
}

impl Drop for AmdAdlx<'_> {
    fn drop(&mut self) {
        unsafe {
            release_display(self.display);
            release_display_services(self.display_services);
            let terminate_status = (self.terminate)();
            if !adlx_succeeded(terminate_status) {
                log::warn!(
                    "ADLXTerminate 返回 {}({terminate_status})",
                    adlx_result_name(terminate_status)
                );
            }
            if let Err(error) = FreeLibrary(self.module) {
                log::warn!("卸载 amdadlx64.dll 失败: {error}");
            }
        }
    }
}

struct AdlxInitialization {
    module: HMODULE,
    terminate: AdlxTerminateFn,
    system: *mut AdlxSystem,
    mapping: *mut AdlxMapping,
    display_services: *mut AdlxDisplayServices,
    display: *mut AdlxDisplay,
}

impl AdlxInitialization {
    unsafe fn finish<'a>(
        mut self,
        target: &AmdDisplayTarget,
        lock: MutexGuard<'static, ()>,
    ) -> Result<AmdAdlx<'a>> {
        let result = (|| -> Result<()> {
            let system_vtable = self
                .system
                .as_ref()
                .and_then(|system| system.vtable.as_ref())
                .ok_or_else(|| anyhow!("ADLX 初始化成功但系统服务为空"))?;
            adlx_check(
                (system_vtable.get_display_services)(self.system, &mut self.display_services),
                "IADLXSystem::GetDisplaysServices",
            )?;
            if self.display_services.is_null() {
                bail!("IADLXSystem::GetDisplaysServices 返回空接口");
            }

            let mapping_vtable = self
                .mapping
                .as_ref()
                .and_then(|mapping| mapping.vtable.as_ref())
                .ok_or_else(|| anyhow!("ADLX 初始化成功但 ADL 映射服务为空"))?;
            adlx_check(
                (mapping_vtable.get_display_from_adl_ids)(
                    self.mapping,
                    target.adapter_index,
                    target.display_index,
                    target.bus_number,
                    target.device_number,
                    target.function_number,
                    &mut self.display,
                ),
                "IADLMapping::GetADLXDisplayFromADLIds",
            )?;
            if self.display.is_null() {
                bail!("IADLMapping::GetADLXDisplayFromADLIds 返回空显示器接口");
            }
            Ok(())
        })();

        if let Err(error) = result {
            release_display(self.display);
            release_display_services(self.display_services);
            let terminate_status = (self.terminate)();
            if !adlx_succeeded(terminate_status) {
                return Err(error.context(format!(
                    "清理失败的 ADLX 初始化时，ADLXTerminate 又返回 {}({terminate_status})",
                    adlx_result_name(terminate_status)
                )));
            }
            return Err(error);
        }

        Ok(AmdAdlx {
            module: self.module,
            terminate: self.terminate,
            display_services: self.display_services,
            display: self.display,
            display_name: target.gdi_device_name.clone(),
            _lock: lock,
            _adl: PhantomData,
        })
    }
}

struct BoolFeature {
    raw: *mut AdlxBoolFeature,
}

impl BoolFeature {
    fn open(adlx: &AmdAdlx<'_>, getter: AdlxGetBoolFeatureFn, name: &str) -> Result<Self> {
        let mut raw = std::ptr::null_mut();
        let status = unsafe { getter(adlx.display_services, adlx.display, &mut raw) };
        adlx_check(status, &format!("IADLXDisplayServices::Get{name}"))?;
        if raw.is_null() {
            bail!("IADLXDisplayServices::Get{name} 返回空接口");
        }
        Ok(Self { raw })
    }

    fn vtable(&self) -> Result<&AdlxBoolFeatureVTable> {
        unsafe {
            self.raw
                .as_ref()
                .and_then(|feature| feature.vtable.as_ref())
                .ok_or_else(|| anyhow!("ADLX 布尔显示设置 vtable 为空"))
        }
    }

    fn supported(&self, name: &str) -> Result<bool> {
        let mut supported = 0;
        unsafe {
            adlx_check(
                (self.vtable()?.is_supported)(self.raw, &mut supported),
                &format!("IADLXDisplay{name}::IsSupported"),
            )?;
        }
        parse_adlx_bool(name, supported)
    }

    fn require_supported(&self, name: &str) -> Result<()> {
        if self.supported(name)? {
            Ok(())
        } else {
            bail!("ADLX 报告当前主显示器不支持{name}")
        }
    }

    fn enabled(&self, name: &str) -> Result<bool> {
        let mut enabled = 0;
        unsafe {
            adlx_check(
                (self.vtable()?.is_enabled)(self.raw, &mut enabled),
                &format!("IADLXDisplay{name}::IsEnabled"),
            )?;
        }
        parse_adlx_bool(name, enabled)
    }

    fn set_enabled(&self, name: &str, enabled: bool) -> Result<i32> {
        unsafe {
            let status = (self.vtable()?.set_enabled)(self.raw, u8::from(enabled));
            adlx_check(status, &format!("IADLXDisplay{name}::SetEnabled"))?;
            Ok(status)
        }
    }
}

impl Drop for BoolFeature {
    fn drop(&mut self) {
        unsafe {
            if let Some(vtable) = self
                .raw
                .as_ref()
                .and_then(|feature| feature.vtable.as_ref())
            {
                (vtable.release)(self.raw);
            }
        }
    }
}

struct ScalingModeFeature {
    raw: *mut AdlxScalingMode,
}

impl ScalingModeFeature {
    fn open(adlx: &AmdAdlx<'_>) -> Result<Self> {
        let mut raw = std::ptr::null_mut();
        unsafe {
            adlx_check(
                (adlx.services_vtable()?.get_scaling_mode)(
                    adlx.display_services,
                    adlx.display,
                    &mut raw,
                ),
                "IADLXDisplayServices::GetScalingMode",
            )?;
        }
        if raw.is_null() {
            bail!("IADLXDisplayServices::GetScalingMode 返回空接口");
        }
        Ok(Self { raw })
    }

    fn vtable(&self) -> Result<&AdlxScalingModeVTable> {
        unsafe {
            self.raw
                .as_ref()
                .and_then(|feature| feature.vtable.as_ref())
                .ok_or_else(|| anyhow!("ADLX 缩放模式 vtable 为空"))
        }
    }

    fn require_supported(&self) -> Result<()> {
        let mut supported = 0;
        unsafe {
            adlx_check(
                (self.vtable()?.is_supported)(self.raw, &mut supported),
                "IADLXDisplayScalingMode::IsSupported",
            )?;
        }
        if parse_adlx_bool("缩放模式", supported)? {
            Ok(())
        } else {
            bail!("ADLX 报告当前主显示器不支持缩放模式")
        }
    }

    fn mode(&self) -> Result<AmdScalingMethod> {
        let mut mode = -1;
        unsafe {
            adlx_check(
                (self.vtable()?.get_mode)(self.raw, &mut mode),
                "IADLXDisplayScalingMode::GetMode",
            )?;
        }
        match mode {
            0 => Ok(AmdScalingMethod::PreserveAspectRatio),
            1 => Ok(AmdScalingMethod::FullPanel),
            2 => Ok(AmdScalingMethod::Centered),
            _ => bail!("ADLX 返回无效的缩放模式: {mode}"),
        }
    }

    fn set_mode(&self, mode: AmdScalingMethod) -> Result<()> {
        let mode = match mode {
            AmdScalingMethod::PreserveAspectRatio => 0,
            AmdScalingMethod::FullPanel => 1,
            AmdScalingMethod::Centered => 2,
        };
        unsafe {
            adlx_check(
                (self.vtable()?.set_mode)(self.raw, mode),
                "IADLXDisplayScalingMode::SetMode",
            )
        }
    }
}

impl Drop for ScalingModeFeature {
    fn drop(&mut self) {
        unsafe {
            if let Some(vtable) = self
                .raw
                .as_ref()
                .and_then(|feature| feature.vtable.as_ref())
            {
                (vtable.release)(self.raw);
            }
        }
    }
}

unsafe fn release_display_services(raw: *mut AdlxDisplayServices) {
    if let Some(vtable) = raw.as_ref().and_then(|services| services.vtable.as_ref()) {
        (vtable.release)(raw);
    }
}

unsafe fn release_display(raw: *mut AdlxDisplay) {
    if let Some(vtable) = raw.as_ref().and_then(|display| display.vtable.as_ref()) {
        (vtable.release)(raw);
    }
}

unsafe fn load_fn<T: Copy>(module: HMODULE, name: &'static [u8]) -> Result<T> {
    let proc = GetProcAddress(module, PCSTR(name.as_ptr()))
        .ok_or_else(|| anyhow!("amdadlx64.dll 缺少导出函数 {}", symbol_name(name)))?;
    Ok(std::mem::transmute_copy(&proc))
}

fn symbol_name(name: &[u8]) -> String {
    String::from_utf8_lossy(name.strip_suffix(&[0]).unwrap_or(name)).into_owned()
}

fn adlx_check(status: i32, operation: &str) -> Result<()> {
    if adlx_succeeded(status) {
        Ok(())
    } else {
        Err(anyhow!(AdlxCallError {
            operation: operation.to_string(),
            status,
        }))
    }
}

fn adlx_succeeded(status: i32) -> bool {
    matches!(
        status,
        ADLX_OK | ADLX_ALREADY_ENABLED | ADLX_ALREADY_INITIALIZED
    )
}

#[derive(Debug)]
struct AdlxCallError {
    operation: String,
    status: i32,
}

impl std::fmt::Display for AdlxCallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} 返回 {}({})",
            self.operation,
            adlx_result_name(self.status),
            self.status
        )
    }
}

impl std::error::Error for AdlxCallError {}

fn adlx_error_code(error: &anyhow::Error) -> Option<i32> {
    error.chain().find_map(|source| {
        source
            .downcast_ref::<AdlxCallError>()
            .map(|error| error.status)
    })
}

fn adlx_result_name(status: i32) -> &'static str {
    match status {
        0 => "ADLX_OK",
        1 => "ADLX_ALREADY_ENABLED",
        2 => "ADLX_ALREADY_INITIALIZED",
        3 => "ADLX_FAIL",
        4 => "ADLX_INVALID_ARGS",
        5 => "ADLX_BAD_VER",
        6 => "ADLX_UNKNOWN_INTERFACE",
        7 => "ADLX_TERMINATED",
        8 => "ADLX_ADL_INIT_ERROR",
        9 => "ADLX_NOT_FOUND",
        10 => "ADLX_INVALID_OBJECT",
        11 => "ADLX_ORPHAN_OBJECTS",
        12 => "ADLX_NOT_SUPPORTED",
        13 => "ADLX_PENDING_OPERATION",
        14 => "ADLX_GPU_INACTIVE",
        15 => "ADLX_GPU_IN_USE",
        16 => "ADLX_TIMEOUT_OPERATION",
        17 => "ADLX_NOT_ACTIVE",
        18 => "ADLX_RESET_NEEDED",
        _ => "ADLX_UNKNOWN_RESULT",
    }
}

fn parse_adlx_bool(name: &str, value: u8) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => bail!("ADLX 返回无效的{name}布尔值: {value}"),
    }
}

fn gpu_scaling_write_rejected_message(
    display_name: &str,
    write_status: i32,
    requested: bool,
    actual: bool,
) -> String {
    let requested_label = if requested { "开启" } else { "关闭" };
    let actual_label = if actual { "开启" } else { "关闭" };
    format!(
        "AMD 驱动公开接口未执行主显示器 {display_name} 的 GPU 缩放{requested_label}请求：IADLXDisplayGPUScaling::SetEnabled 返回 {}({write_status})，但重新读取的实际状态仍为{actual_label}。请先在 AMD Software 的“设置 > 显示器”中手动{requested_label} GPU 缩放；如果 AMD Software 的开关也立即恢复为{actual_label}，请安装 AMD 官网或电脑厂商提供的最新显示驱动，重启 Windows 后重新打开 ValStretch 的高级设置重试",
        adlx_result_name(write_status),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn c_vtable_layouts_match_adlx_sdk() {
        let pointer = size_of::<*const c_void>();
        assert_eq!(size_of::<AdlxSystemVTable>(), 12 * pointer);
        assert_eq!(size_of::<AdlxMappingVTable>(), 8 * pointer);
        assert_eq!(size_of::<AdlxDisplayServicesVTable>(), 20 * pointer);
        assert_eq!(size_of::<AdlxDisplayVTable>(), 3 * pointer);
        assert_eq!(size_of::<AdlxBoolFeatureVTable>(), 6 * pointer);
        assert_eq!(size_of::<AdlxScalingModeVTable>(), 6 * pointer);
        assert_eq!(size_of::<u64>(), 8);
    }

    #[test]
    fn adlx_result_codes_follow_official_success_macro() {
        assert!(adlx_succeeded(ADLX_OK));
        assert!(adlx_succeeded(ADLX_ALREADY_ENABLED));
        assert!(adlx_succeeded(ADLX_ALREADY_INITIALIZED));
        assert!(!adlx_succeeded(3));
        assert!(!adlx_succeeded(ADLX_NOT_SUPPORTED));
    }

    #[test]
    fn gpu_scaling_rejection_explains_driver_no_op_and_recovery() {
        let message = gpu_scaling_write_rejected_message(r"\\.\DISPLAY1", ADLX_OK, false, true);

        assert!(message.contains(r"主显示器 \\.\DISPLAY1"));
        assert!(message.contains("返回 ADLX_OK(0)"));
        assert!(message.contains("实际状态仍为开启"));
        assert!(message.contains("AMD Software"));
        assert!(message.contains("手动关闭 GPU 缩放"));
        assert!(message.contains("重启 Windows 后重新打开 ValStretch 的高级设置重试"));
    }

    #[test]
    #[ignore = "reads AMD display settings through ADLX without changing driver state"]
    fn primary_display_scaling_read_only_probe() {
        let adl = AmdAdl::load().expect("load AMD ADL2");
        let target = adl
            .primary_target(r"\\.\DISPLAY1")
            .expect("map Windows primary display to AMD ADL2");
        let adlx = AmdAdlx::load(&adl, &target).expect("map AMD primary display to ADLX");
        let settings = adlx
            .scaling_settings()
            .expect("read AMD display settings through ADLX");
        eprintln!("target={target:?}, ADLX settings={settings:?}");
    }

    #[test]
    #[ignore = "writes each current AMD display value back through ADLX and verifies it"]
    fn primary_display_scaling_idempotent_write_probe() {
        let adl = AmdAdl::load().expect("load AMD ADL2");
        let target = adl
            .primary_target(r"\\.\DISPLAY1")
            .expect("map Windows primary display to AMD ADL2");
        let adlx = AmdAdlx::load(&adl, &target).expect("map AMD primary display to ADLX");
        let before = adlx
            .scaling_settings()
            .expect("read AMD settings before writes");

        adlx.set_gpu_scaling(before.gpu_scaling)
            .expect("write current GPU scaling value");
        adlx.set_scaling_method(before.method)
            .expect("write current scaling method");
        adlx.set_integer_scaling(before.integer_scaling)
            .expect("write current integer scaling value");
        adlx.set_hdcp(before.hdcp)
            .expect("write current HDCP value");

        assert_eq!(
            adlx.scaling_settings()
                .expect("read AMD settings after idempotent writes"),
            before
        );
    }

    #[test]
    #[ignore = "temporarily toggles AMD GPU scaling through ADLX and always restores it"]
    fn primary_display_gpu_scaling_round_trip_probe() {
        let adl = AmdAdl::load().expect("load AMD ADL2");
        let target = adl
            .primary_target(r"\\.\DISPLAY1")
            .expect("map Windows primary display to AMD ADL2");
        let adlx = AmdAdlx::load(&adl, &target).expect("map AMD primary display to ADLX");
        let before = adlx
            .scaling_settings()
            .expect("read AMD settings before GPU scaling round trip");
        let temporary = !before.gpu_scaling;

        let change = adlx.set_gpu_scaling(temporary);
        let restore = adlx.set_gpu_scaling(before.gpu_scaling);
        let after_restore = adlx
            .scaling_settings()
            .expect("read AMD settings after GPU scaling restore");

        restore.expect("restore original AMD GPU scaling value through ADLX");
        assert_eq!(after_restore, before, "restore original AMD settings");
        change.expect("temporarily change AMD GPU scaling through ADLX");
    }
}
