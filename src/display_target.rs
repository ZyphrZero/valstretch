//! 禁用监视器路线使用的显示目标身份探针。
//!
//! 本模块只读取 Windows CCD、Monitor PnP 与 NVIDIA display ID，不修改设备状态、
//! 显示拓扑或分辨率。新路线后续的所有写操作都必须建立在这里返回的精确映射上。

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Windows CCD 使用的精确刷新率。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RationalRefreshRate {
    pub numerator: u32,
    pub denominator: u32,
}

impl RationalRefreshRate {
    pub fn as_hz(self) -> Option<f64> {
        (self.denominator != 0).then(|| self.numerator as f64 / self.denominator as f64)
    }
}

/// 一个 Monitor 设备接口及其当前 PnP 状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorDeviceIdentity {
    pub interface_path: String,
    pub instance_id: String,
    pub devnode_status: u32,
    pub problem_code: u32,
    pub started: bool,
}

/// 探针映射结果。失败是显式诊断结果，不会触发替代选择或 fallback。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
pub enum ProbeMapping<T> {
    Matched(T),
    Failed(String),
}

impl<T> ProbeMapping<T> {
    pub fn matched(&self) -> Option<&T> {
        match self {
            Self::Matched(value) => Some(value),
            Self::Failed(_) => None,
        }
    }
}

/// 一条活动 Windows 显示路径的只读快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayTargetProbe {
    pub gdi_device_name: String,
    pub monitor_friendly_name: String,
    pub monitor_device_path: String,
    pub adapter_luid_high: i32,
    pub adapter_luid_low: u32,
    pub source_id: u32,
    pub target_id: u32,
    pub is_primary: bool,
    pub target_available: bool,
    pub path_flags: u32,
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u32,
    pub refresh_rate: RationalRefreshRate,
    pub output_technology: i32,
    pub rotation: i32,
    pub scaling: i32,
    pub monitor: ProbeMapping<MonitorDeviceIdentity>,
    pub nvidia_display_id: ProbeMapping<u32>,
}

/// 枚举当前所有活动显示路径，并建立 CCD、Monitor PnP 与 NVIDIA 身份映射。
pub fn probe_active_display_targets() -> Result<Vec<DisplayTargetProbe>> {
    imp::probe_active_display_targets()
}

#[cfg(windows)]
mod imp {
    use super::{DisplayTargetProbe, MonitorDeviceIdentity, ProbeMapping, RationalRefreshRate};
    use crate::nvapi::NvApi;
    use anyhow::{bail, Context, Result};
    use std::ffi::CString;
    use std::mem::size_of;
    use std::slice;

    use windows::core::{Error as WindowsError, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_Status, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
        SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
        CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, DN_STARTED, HDEVINFO,
        SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    };
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
        GUID_DEVINTERFACE_MONITOR, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::Win32::Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
    };
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplaySettingsExW, DEVMODEW, DISPLAY_DEVICEW,
        DISPLAY_DEVICE_PRIMARY_DEVICE, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_FLAGS,
    };

    const MAX_CCD_RETRIES: usize = 4;

    struct DeviceInfoSet(HDEVINFO);

    impl Drop for DeviceInfoSet {
        fn drop(&mut self) {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }

    pub(super) fn probe_active_display_targets() -> Result<Vec<DisplayTargetProbe>> {
        unsafe {
            let monitor_devices = enumerate_monitor_devices()?;
            let (paths, _modes) = query_active_display_paths()?;
            let primary_gdi_name = primary_gdi_device_name()?;
            let nvapi = NvApi::load().map_err(|error| format!("{error:#}"));

            let mut probes = Vec::with_capacity(paths.len());
            for path in paths {
                let source = source_device_name(&path)?;
                let target = target_device_name(&path)?;
                let gdi_device_name = wide_to_string(&source.viewGdiDeviceName);
                if gdi_device_name.is_empty() {
                    bail!(
                        "CCD source adapter={:#010x}:{:#010x} source_id={} 没有 GDI 设备名",
                        path.sourceInfo.adapterId.HighPart,
                        path.sourceInfo.adapterId.LowPart,
                        path.sourceInfo.id
                    );
                }

                let (width, height, bits_per_pixel) = current_gdi_mode(&gdi_device_name)?;
                let monitor_device_path = wide_to_string(&target.monitorDevicePath);
                let monitor = match_exact_monitor(&monitor_device_path, &monitor_devices);
                let nvidia_display_id = match &nvapi {
                    Ok(api) => match CString::new(gdi_device_name.as_bytes()) {
                        Ok(name) => api
                            .display_id_by_name(&name)
                            .map(ProbeMapping::Matched)
                            .unwrap_or_else(|error| ProbeMapping::Failed(format!("{error:#}"))),
                        Err(_) => ProbeMapping::Failed(format!(
                            "GDI 设备名包含 NUL，无法传给 NVAPI: {gdi_device_name:?}"
                        )),
                    },
                    Err(error) => ProbeMapping::Failed(error.clone()),
                };

                probes.push(DisplayTargetProbe {
                    gdi_device_name: gdi_device_name.clone(),
                    monitor_friendly_name: wide_to_string(&target.monitorFriendlyDeviceName),
                    monitor_device_path,
                    adapter_luid_high: path.sourceInfo.adapterId.HighPart,
                    adapter_luid_low: path.sourceInfo.adapterId.LowPart,
                    source_id: path.sourceInfo.id,
                    target_id: path.targetInfo.id,
                    is_primary: gdi_device_name.eq_ignore_ascii_case(&primary_gdi_name),
                    target_available: path.targetInfo.targetAvailable.as_bool(),
                    path_flags: path.flags,
                    width,
                    height,
                    bits_per_pixel,
                    refresh_rate: RationalRefreshRate {
                        numerator: path.targetInfo.refreshRate.Numerator,
                        denominator: path.targetInfo.refreshRate.Denominator,
                    },
                    output_technology: path.targetInfo.outputTechnology.0,
                    rotation: path.targetInfo.rotation.0,
                    scaling: path.targetInfo.scaling.0,
                    monitor,
                    nvidia_display_id,
                });
            }

            if probes.is_empty() {
                bail!("QueryDisplayConfig 没有返回活动显示路径");
            }
            Ok(probes)
        }
    }

    unsafe fn query_active_display_paths(
    ) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
        for _ in 0..MAX_CCD_RETRIES {
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            let status = GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                &mut mode_count,
            );
            if status != ERROR_SUCCESS {
                bail!(
                    "GetDisplayConfigBufferSizes 失败，Win32 错误码 {}",
                    status.0
                );
            }

            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            let status = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            );
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if status != ERROR_SUCCESS {
                bail!("QueryDisplayConfig 失败，Win32 错误码 {}", status.0);
            }

            paths.truncate(path_count as usize);
            modes.truncate(mode_count as usize);
            return Ok((paths, modes));
        }
        bail!("显示拓扑持续变化，QueryDisplayConfig 连续 {MAX_CCD_RETRIES} 次返回缓冲区不足")
    }

    unsafe fn source_device_name(
        path: &DISPLAYCONFIG_PATH_INFO,
    ) -> Result<DISPLAYCONFIG_SOURCE_DEVICE_NAME> {
        let mut packet = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: device_info_header(
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
                path.sourceInfo.adapterId,
                path.sourceInfo.id,
            ),
            ..Default::default()
        };
        let status = DisplayConfigGetDeviceInfo(&mut packet.header);
        if status != ERROR_SUCCESS.0 as i32 {
            bail!(
                "DisplayConfigGetDeviceInfo(source {}) 失败，Win32 错误码 {status}",
                path.sourceInfo.id
            );
        }
        Ok(packet)
    }

    unsafe fn target_device_name(
        path: &DISPLAYCONFIG_PATH_INFO,
    ) -> Result<DISPLAYCONFIG_TARGET_DEVICE_NAME> {
        let mut packet = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: device_info_header(
                DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(),
                path.targetInfo.adapterId,
                path.targetInfo.id,
            ),
            ..Default::default()
        };
        let status = DisplayConfigGetDeviceInfo(&mut packet.header);
        if status != ERROR_SUCCESS.0 as i32 {
            bail!(
                "DisplayConfigGetDeviceInfo(target {}) 失败，Win32 错误码 {status}",
                path.targetInfo.id
            );
        }
        Ok(packet)
    }

    fn device_info_header(
        info_type: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE,
        size: usize,
        adapter_id: windows::Win32::Foundation::LUID,
        id: u32,
    ) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: info_type,
            size: size as u32,
            adapterId: adapter_id,
            id,
        }
    }

    unsafe fn current_gdi_mode(gdi_device_name: &str) -> Result<(u32, u32, u32)> {
        let wide = wide_null(gdi_device_name);
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        let ok = EnumDisplaySettingsExW(
            PCWSTR(wide.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
            ENUM_DISPLAY_SETTINGS_FLAGS(0),
        );
        if !ok.as_bool() {
            bail!("EnumDisplaySettingsExW({gdi_device_name}) 读取当前模式失败");
        }
        Ok((mode.dmPelsWidth, mode.dmPelsHeight, mode.dmBitsPerPel))
    }

    unsafe fn primary_gdi_device_name() -> Result<String> {
        let mut index = 0u32;
        loop {
            let mut device = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(PCWSTR::null(), index, &mut device, 0).as_bool() {
                break;
            }
            if device.StateFlags.0 & DISPLAY_DEVICE_PRIMARY_DEVICE.0 != 0 {
                let name = wide_to_string(&device.DeviceName);
                if name.is_empty() {
                    bail!("主显示器的 GDI 设备名为空");
                }
                return Ok(name);
            }
            index += 1;
        }
        bail!("EnumDisplayDevicesW 没有找到主显示设备")
    }

    unsafe fn enumerate_monitor_devices() -> Result<Vec<MonitorDeviceIdentity>> {
        let flags = DIGCF_PRESENT | DIGCF_DEVICEINTERFACE;
        let info_set = DeviceInfoSet(
            SetupDiGetClassDevsW(
                Some(&GUID_DEVINTERFACE_MONITOR),
                PCWSTR::null(),
                None,
                flags,
            )
            .context("SetupDiGetClassDevsW(GUID_DEVINTERFACE_MONITOR) 失败")?,
        );

        let mut devices = Vec::new();
        let mut index = 0u32;
        loop {
            let mut interface_data = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            match SetupDiEnumDeviceInterfaces(
                info_set.0,
                None,
                &GUID_DEVINTERFACE_MONITOR,
                index,
                &mut interface_data,
            ) {
                Ok(()) => {}
                Err(error) if is_win32_error(&error, ERROR_NO_MORE_ITEMS.0) => break,
                Err(error) => {
                    return Err(error)
                        .context(format!("SetupDiEnumDeviceInterfaces(index={index}) 失败"));
                }
            }

            devices.push(monitor_device_from_interface(info_set.0, &interface_data)?);
            index += 1;
        }
        Ok(devices)
    }

    unsafe fn monitor_device_from_interface(
        info_set: HDEVINFO,
        interface_data: &SP_DEVICE_INTERFACE_DATA,
    ) -> Result<MonitorDeviceIdentity> {
        let mut required_size = 0u32;
        match SetupDiGetDeviceInterfaceDetailW(
            info_set,
            interface_data,
            None,
            0,
            Some(&mut required_size),
            None,
        ) {
            Ok(()) => {}
            Err(error) if is_win32_error(&error, ERROR_INSUFFICIENT_BUFFER.0) => {}
            Err(error) => return Err(error).context("查询 Monitor interface detail 大小失败"),
        }
        if required_size < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 {
            bail!("Monitor interface detail 返回无效大小 {required_size}");
        }

        // SetupAPI 要求结构按指针对齐，不能用只保证 1 字节对齐的 Vec<u8>。
        let word_size = size_of::<usize>();
        let word_count = (required_size as usize).div_ceil(word_size);
        let mut detail_storage = vec![0usize; word_count];
        let detail_ptr = detail_storage
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;

        let mut device_info = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        SetupDiGetDeviceInterfaceDetailW(
            info_set,
            interface_data,
            Some(detail_ptr),
            required_size,
            None,
            Some(&mut device_info),
        )
        .context("读取 Monitor interface detail 失败")?;

        let path_ptr = (*detail_ptr).DevicePath.as_ptr();
        let path_offset = path_ptr as usize - detail_ptr as usize;
        let max_path_units = (required_size as usize - path_offset) / size_of::<u16>();
        let interface_path = wide_to_string(slice::from_raw_parts(path_ptr, max_path_units));
        if interface_path.is_empty() {
            bail!("SetupDiGetDeviceInterfaceDetailW 返回空 Monitor interface path");
        }

        let instance_id = device_instance_id(info_set, &device_info)?;
        let mut devnode_status = Default::default();
        let mut problem_code = Default::default();
        let config_ret = CM_Get_DevNode_Status(
            &mut devnode_status,
            &mut problem_code,
            device_info.DevInst,
            0,
        );
        if config_ret != CR_SUCCESS {
            bail!(
                "CM_Get_DevNode_Status({instance_id}) 失败，CONFIGRET {}",
                config_ret.0
            );
        }

        Ok(MonitorDeviceIdentity {
            interface_path,
            instance_id,
            devnode_status: devnode_status.0,
            problem_code: problem_code.0,
            started: devnode_status.0 & DN_STARTED.0 != 0,
        })
    }

    unsafe fn device_instance_id(
        info_set: HDEVINFO,
        device_info: &SP_DEVINFO_DATA,
    ) -> Result<String> {
        let mut required_size = 0u32;
        match SetupDiGetDeviceInstanceIdW(info_set, device_info, None, Some(&mut required_size)) {
            Ok(()) => {}
            Err(error) if is_win32_error(&error, ERROR_INSUFFICIENT_BUFFER.0) => {}
            Err(error) => return Err(error).context("查询 Monitor instance ID 大小失败"),
        }
        if required_size == 0 {
            bail!("SetupDiGetDeviceInstanceIdW 返回空 instance ID");
        }

        let mut buffer = vec![0u16; required_size as usize];
        SetupDiGetDeviceInstanceIdW(info_set, device_info, Some(&mut buffer), None)
            .context("读取 Monitor instance ID 失败")?;
        let instance_id = wide_to_string(&buffer);
        if instance_id.is_empty() {
            bail!("SetupDiGetDeviceInstanceIdW 返回空 instance ID");
        }
        Ok(instance_id)
    }

    fn match_exact_monitor(
        monitor_device_path: &str,
        devices: &[MonitorDeviceIdentity],
    ) -> ProbeMapping<MonitorDeviceIdentity> {
        if monitor_device_path.is_empty() {
            return ProbeMapping::Failed("CCD target 没有 monitorDevicePath".to_string());
        }
        let matches = devices
            .iter()
            .filter(|device| {
                device
                    .interface_path
                    .eq_ignore_ascii_case(monitor_device_path)
            })
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [device] => ProbeMapping::Matched((*device).clone()),
            [] => ProbeMapping::Failed(format!(
                "没有 Monitor interface 精确匹配 {monitor_device_path}"
            )),
            _ => ProbeMapping::Failed(format!(
                "有 {} 个 Monitor interface 同时匹配 {monitor_device_path}",
                matches.len()
            )),
        }
    }

    fn is_win32_error(error: &WindowsError, code: u32) -> bool {
        let expected = (0x8007_0000u32 | code) as i32;
        error.code().0 == expected
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_to_string(value: &[u16]) -> String {
        let len = value
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(value.len());
        String::from_utf16_lossy(&value[..len])
    }
}

#[cfg(not(windows))]
mod imp {
    use super::DisplayTargetProbe;
    use anyhow::{bail, Result};

    pub(super) fn probe_active_display_targets() -> Result<Vec<DisplayTargetProbe>> {
        bail!("显示目标身份探针仅支持 Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rational_refresh_rate_preserves_fraction() {
        let rate = RationalRefreshRate {
            numerator: 240_000,
            denominator: 1_001,
        };
        let hz = rate.as_hz().unwrap();
        assert!((hz - 239.760_239).abs() < 0.000_001);
    }

    #[test]
    fn zero_denominator_is_explicitly_invalid() {
        let rate = RationalRefreshRate {
            numerator: 60,
            denominator: 0,
        };
        assert_eq!(rate.as_hz(), None);
    }

    #[test]
    fn failed_mapping_does_not_expose_a_value() {
        let mapping = ProbeMapping::<u32>::Failed("unmapped".to_string());
        assert_eq!(mapping.matched(), None);
    }
}
