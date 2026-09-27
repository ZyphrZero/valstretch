//! 禁用监视器路线使用的显示目标身份探针。
//!
//! 本模块只读取 Windows CCD、Monitor PnP 与 NVIDIA display ID，不修改设备状态、
//! 显示拓扑或分辨率。新路线后续的所有写操作都必须建立在这里返回的精确映射上。

use anyhow::{bail, Result};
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

/// 与 CCD source GDI 名称精确对应的 Windows 显示适配器。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayAdapterIdentity {
    pub gdi_device_name: String,
    pub device_description: String,
    pub instance_id: String,
    pub registry_key: String,
    pub state_flags: u32,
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
    pub adapter_device_path: String,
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
    pub adapter: ProbeMapping<DisplayAdapterIdentity>,
    pub monitor: ProbeMapping<MonitorDeviceIdentity>,
    pub nvidia_display_id: ProbeMapping<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayAdapterKind {
    Amd,
    Nvidia,
    Virtual,
    Other,
}

/// 确认 CCD 主显示路径和 GDI adapter 都精确指向 AMD PCI 设备。
///
/// AMD ADL 使用另一套显示拓扑。只有 Windows 显示源身份明确为 AMD 时，后续才允许
/// 用 GDI 名称进入 ADL 映射，避免虚拟显示器占用主路径时写入另一台旧显示器。
pub fn require_amd_display_source(probe: &DisplayTargetProbe) -> Result<()> {
    validate_amd_display_source_identity(
        &probe.monitor_friendly_name,
        &probe.gdi_device_name,
        &probe.adapter_device_path,
        &probe.adapter,
    )
}

fn validate_amd_display_source_identity(
    monitor_name: &str,
    gdi_device_name: &str,
    adapter_device_path: &str,
    adapter: &ProbeMapping<DisplayAdapterIdentity>,
) -> Result<()> {
    let identity = match adapter {
        ProbeMapping::Matched(identity) => identity,
        ProbeMapping::Failed(error) => {
            bail!(
                "无法验证主显示器 {monitor_name}（{gdi_device_name}）的 Windows 显示适配器：CCD adapter path 为 {adapter_device_path}，GDI adapter 精确映射失败: {error}；为避免写入错误显示器，未调用 AMD 驱动。请在“设备管理器 > 显示适配器”中确认 AMD 显卡工作正常，将该显示器设为主显示器，然后重新打开 ValStretch 后重试"
            )
        }
    };
    if !identity
        .gdi_device_name
        .eq_ignore_ascii_case(gdi_device_name)
    {
        bail!(
            "主显示器 GDI 身份冲突：CCD 为 {gdi_device_name}，adapter 映射为 {}；为避免写入错误显示器，未调用 AMD 驱动。请在 Windows 显示设置中重新确认主显示器，然后重新打开 ValStretch 后重试",
            identity.gdi_device_name
        );
    }
    if identity.device_description.trim().is_empty() || identity.instance_id.trim().is_empty() {
        bail!(
            "主显示器 {monitor_name}（{gdi_device_name}）的显示适配器身份不完整：description={:?}, instance_id={:?}, CCD adapter path={adapter_device_path}；为避免写入错误显示器，未调用 AMD 驱动。请在“设备管理器 > 显示适配器”中重新启用 AMD 显卡并重启 Windows，然后重新打开 ValStretch 后重试",
            identity.device_description,
            identity.instance_id
        );
    }

    let ccd_kind = classify_display_adapter_identifier(adapter_device_path);
    let gdi_kind = classify_display_adapter_identifier(&identity.instance_id);
    if ccd_kind != gdi_kind {
        bail!(
            "主显示器 {monitor_name}（{gdi_device_name}）的显示适配器身份冲突：CCD adapter path={adapter_device_path}，GDI adapter={}（{}）；为避免写入错误显示器，未调用 AMD 驱动。请在“设备管理器 > 显示适配器”中禁用虚拟显示设备，确认显示器由 AMD 显卡直接驱动，然后重新打开 ValStretch 后重试",
            identity.device_description,
            identity.instance_id
        );
    }

    match ccd_kind {
        DisplayAdapterKind::Amd => Ok(()),
        DisplayAdapterKind::Virtual => bail!(
            "主显示器 {monitor_name}（{gdi_device_name}）当前由虚拟显示适配器 {}（{}，CCD adapter path={adapter_device_path}）提供显示源，不是 AMD 显卡直连目标；AMD 驱动无法读取或修改该显示器的缩放和自定义分辨率。请关闭该虚拟适配器对应的远程控制、串流或虚拟显示功能，在“设备管理器 > 显示适配器”中禁用 {}，确认显示器线缆连接到 AMD 显卡并在 Windows 中设为主显示器，然后重新打开 ValStretch 后重试",
            identity.device_description,
            identity.instance_id,
            identity.device_description
        ),
        DisplayAdapterKind::Nvidia | DisplayAdapterKind::Other => bail!(
            "主显示器 {monitor_name}（{gdi_device_name}）当前由 {}（{}，CCD adapter path={adapter_device_path}）提供显示源，不是 AMD 显示适配器；AMD 驱动无法读取或修改该目标。请确认显示器线缆连接到 AMD 显卡并在 Windows 中设为主显示器，然后重新打开 ValStretch 后重试",
            identity.device_description,
            identity.instance_id
        ),
    }
}

fn classify_display_adapter_identifier(identifier: &str) -> DisplayAdapterKind {
    let normalized = identifier.trim().to_ascii_uppercase();
    let normalized = normalized
        .strip_prefix(r"\\?\")
        .unwrap_or(normalized.as_str());
    if normalized.starts_with("PCI#VEN_1002&") || normalized.starts_with("PCI\\VEN_1002&") {
        DisplayAdapterKind::Amd
    } else if normalized.starts_with("PCI#VEN_10DE&") || normalized.starts_with("PCI\\VEN_10DE&") {
        DisplayAdapterKind::Nvidia
    } else if normalized.starts_with("ROOT#") || normalized.starts_with("ROOT\\") {
        DisplayAdapterKind::Virtual
    } else {
        DisplayAdapterKind::Other
    }
}

/// 枚举当前所有活动显示路径，并建立 CCD、Monitor PnP 与 NVIDIA 身份映射。
pub fn probe_active_display_targets() -> Result<Vec<DisplayTargetProbe>> {
    imp::probe_active_display_targets()
}

/// 一条活动显示路径的恢复身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDisplaySource {
    pub gdi_device_name: String,
    pub monitor_device_path: String,
    pub monitor_instance_id: String,
}

/// 把事务保存的桌面显示身份解析为当前 GDI 设备名。
///
/// GDI 显示编号（`\\.\DISPLAYn`）在 Monitor 被禁用再启用、显卡驱动升级（未重启）或
/// 显示连接变化后会被 Windows 重新分配（实测 DISPLAY29 → DISPLAY1），冻结的编号可能
/// 已不存在或已指向其他显示器，因此恢复前必须重新解析。匹配按身份强度分层，且每层
/// 只接受唯一命中：
/// 1. 事务记录了 Monitor 设备接口路径时按它匹配（同一台显示器接同一端口时跨会话稳定，
///    驱动升级也不会改变）；
/// 2. 事务的 Monitor 快照只含一台显示器时按 Monitor instance ID 匹配——它与设备路径
///    指向同一台物理显示器，可在 Windows 禁用期间清空路径、或旧事务缺少路径时识别同一
///    台显示器；多显示器快照无法判断原桌面模式属于哪一台，跳过该层；
/// 3. 只有从未记录设备路径的旧事务才按原 GDI 编号匹配；记录过路径的事务不再回退编号
///    匹配，因为旧编号可能已指向另一台显示器。
pub fn resolve_saved_display_source(
    saved_gdi_device_name: &str,
    saved_monitor_device_path: &str,
    saved_monitor_instance_ids: &[String],
    active: &[ActiveDisplaySource],
) -> Result<String> {
    let saved_path = saved_monitor_device_path.trim();
    let path_recorded = !saved_path.is_empty();
    if path_recorded {
        if let Some(resolved) = unique_active_source(active, saved_path, |source, key| {
            source.monitor_device_path.trim().eq_ignore_ascii_case(key)
        })? {
            return Ok(resolved);
        }
    }
    if let [only_monitor] = saved_monitor_instance_ids {
        let only_instance = only_monitor.trim();
        if !only_instance.is_empty() {
            if let Some(resolved) = unique_active_source(active, only_instance, |source, key| {
                source.monitor_instance_id.trim().eq_ignore_ascii_case(key)
            })? {
                return Ok(resolved);
            }
        }
    }
    if !path_recorded {
        if let Some(resolved) =
            unique_active_source(active, saved_gdi_device_name, |source, key| {
                source.gdi_device_name.eq_ignore_ascii_case(key)
            })?
        {
            return Ok(resolved);
        }
    }
    let identity = if path_recorded {
        format!("原显示编号 {saved_gdi_device_name}，Monitor 设备路径 {saved_path}")
    } else {
        format!("原显示编号 {saved_gdi_device_name}")
    };
    bail!(
        "当前显示拓扑中没有找到原桌面分辨率所属的显示器（{identity}）。\
         显示器被禁用再启用、更新显卡驱动（即使未重启 Windows）或更改显示连接后，Windows 会重新分配 \
         \\\\.\\DISPLAYn 显示编号，原编号可能已不存在或已指向其他显示器。\
         请确认原显示器已连接、通电并在 Windows“设置 > 系统 > 显示”中可见；\
         若刚更新过显卡驱动或更改过显示连接，请重启 Windows 让显示拓扑重建，再以管理员身份重新启动 \
         ValStretch 自动重试恢复；若已确认不再使用该显示器，请在 Windows 显示设置中手动恢复分辨率与排列，\
         然后删除恢复记录文件以解除自动模式锁定"
    )
}

fn unique_active_source(
    active: &[ActiveDisplaySource],
    key: &str,
    matches: impl Fn(&ActiveDisplaySource, &str) -> bool,
) -> Result<Option<String>> {
    let matched: Vec<&ActiveDisplaySource> = active
        .iter()
        .filter(|source| matches(source, key))
        .collect();
    match matched.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one.gdi_device_name.clone())),
        many => bail!(
            "当前有 {} 条活动显示路径同时匹配 {key}，无法唯一确定原桌面显示器；\
             请在 Windows“设置 > 系统 > 显示”中整理显示器排列（断开重复连接）后重试恢复",
            many.len()
        ),
    }
}

/// 按事务保存的显示身份探测当前活动显示路径并解析 GDI 设备名。
pub fn resolve_current_display_source(
    saved_gdi_device_name: &str,
    saved_monitor_device_path: &str,
    saved_monitor_instance_ids: &[String],
) -> Result<String> {
    let active: Vec<ActiveDisplaySource> = probe_active_display_targets()?
        .into_iter()
        .map(|probe| ActiveDisplaySource {
            gdi_device_name: probe.gdi_device_name,
            monitor_device_path: probe.monitor_device_path,
            monitor_instance_id: probe
                .monitor
                .matched()
                .map(|monitor| monitor.instance_id.clone())
                .unwrap_or_default(),
        })
        .collect();
    resolve_saved_display_source(
        saved_gdi_device_name,
        saved_monitor_device_path,
        saved_monitor_instance_ids,
        &active,
    )
}

#[cfg(windows)]
mod imp {
    use super::{
        DisplayAdapterIdentity, DisplayTargetProbe, MonitorDeviceIdentity, ProbeMapping,
        RationalRefreshRate,
    };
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
        DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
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
                let ccd_adapter = adapter_device_name(path.sourceInfo.adapterId)?;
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
                let adapter = match_exact_gdi_adapter(&gdi_device_name);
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
                    adapter_device_path: wide_to_string(&ccd_adapter.adapterDevicePath),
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
                    adapter,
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

    unsafe fn adapter_device_name(
        adapter_id: windows::Win32::Foundation::LUID,
    ) -> Result<DISPLAYCONFIG_ADAPTER_NAME> {
        let mut packet = DISPLAYCONFIG_ADAPTER_NAME {
            header: device_info_header(
                DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                size_of::<DISPLAYCONFIG_ADAPTER_NAME>(),
                adapter_id,
                0,
            ),
            ..Default::default()
        };
        let status = DisplayConfigGetDeviceInfo(&mut packet.header);
        if status != ERROR_SUCCESS.0 as i32 {
            bail!(
                "DisplayConfigGetDeviceInfo(adapter {:#010x}:{:#010x}) 失败，Win32 错误码 {status}",
                adapter_id.HighPart,
                adapter_id.LowPart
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

    unsafe fn match_exact_gdi_adapter(
        gdi_device_name: &str,
    ) -> ProbeMapping<DisplayAdapterIdentity> {
        let mut matches = Vec::new();
        let mut index = 0u32;
        loop {
            let mut device = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(PCWSTR::null(), index, &mut device, 0).as_bool() {
                break;
            }
            let name = wide_to_string(&device.DeviceName);
            if name.eq_ignore_ascii_case(gdi_device_name) {
                matches.push(DisplayAdapterIdentity {
                    gdi_device_name: name,
                    device_description: wide_to_string(&device.DeviceString),
                    instance_id: wide_to_string(&device.DeviceID),
                    registry_key: wide_to_string(&device.DeviceKey),
                    state_flags: device.StateFlags.0,
                });
            }
            index += 1;
        }

        match matches.as_slice() {
            [adapter] => ProbeMapping::Matched(adapter.clone()),
            [] => ProbeMapping::Failed(format!(
                "EnumDisplayDevicesW 没有 adapter 精确匹配 {gdi_device_name}"
            )),
            _ => ProbeMapping::Failed(format!(
                "EnumDisplayDevicesW 有 {} 个 adapter 同时匹配 {gdi_device_name}",
                matches.len()
            )),
        }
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
                "CM_Get_DevNode_Status({instance_id}) 失败：{}",
                crate::monitor_device::describe_configret(
                    config_ret.0,
                    crate::monitor_device::DevNodeOperation::QueryStatus
                )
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

    fn active_source(gdi: &str, path: &str, instance: &str) -> ActiveDisplaySource {
        ActiveDisplaySource {
            gdi_device_name: gdi.to_string(),
            monitor_device_path: path.to_string(),
            monitor_instance_id: instance.to_string(),
        }
    }

    const PHYSICAL_PATH: &str = r"\\?\DISPLAY#VSNP123#5&2b3f&0&UID256#{e6f7...";
    const PHYSICAL_INSTANCE: &str = r"DISPLAY\VSNP123\5&2b3f&0&UID256";

    #[test]
    fn recorded_monitor_path_survives_gdi_renumbering() {
        let active = [
            active_source(r"\\.\DISPLAY1", PHYSICAL_PATH, PHYSICAL_INSTANCE),
            active_source(r"\\.\DISPLAY3", r"\\?\DISPLAY#OTHER#", r"DISPLAY\OTHER\1"),
        ];

        let resolved = resolve_saved_display_source(
            r"\\.\DISPLAY2",
            PHYSICAL_PATH,
            &[PHYSICAL_INSTANCE.to_string()],
            &active,
        )
        .unwrap();

        assert_eq!(resolved, r"\\.\DISPLAY1");
    }

    #[test]
    fn instance_id_identifies_the_monitor_when_windows_clears_the_path() {
        let active = [active_source(r"\\.\DISPLAY1", "", PHYSICAL_INSTANCE)];

        let resolved = resolve_saved_display_source(
            r"\\.\DISPLAY2",
            PHYSICAL_PATH,
            &[PHYSICAL_INSTANCE.to_string()],
            &active,
        )
        .unwrap();

        assert_eq!(resolved, r"\\.\DISPLAY1");
    }

    #[test]
    fn legacy_single_monitor_journal_without_path_matches_by_instance_id() {
        let active = [active_source(
            r"\\.\DISPLAY1",
            PHYSICAL_PATH,
            PHYSICAL_INSTANCE,
        )];

        let resolved = resolve_saved_display_source(
            r"\\.\DISPLAY2",
            "",
            &[PHYSICAL_INSTANCE.to_string()],
            &active,
        )
        .unwrap();

        assert_eq!(resolved, r"\\.\DISPLAY1");
    }

    #[test]
    fn legacy_journal_without_path_still_matches_the_saved_gdi_name() {
        let active = [active_source(
            r"\\.\DISPLAY2",
            PHYSICAL_PATH,
            PHYSICAL_INSTANCE,
        )];

        let resolved = resolve_saved_display_source(
            r"\\.\DISPLAY2",
            "",
            &[PHYSICAL_INSTANCE.to_string()],
            &active,
        )
        .unwrap();

        assert_eq!(resolved, r"\\.\DISPLAY2");
    }

    #[test]
    fn legacy_multi_monitor_journal_never_guesses_by_instance_id() {
        let active = [
            active_source(r"\\.\DISPLAY1", r"\\?\DISPLAY#A#", r"DISPLAY\A\1"),
            active_source(r"\\.\DISPLAY2", r"\\?\DISPLAY#B#", r"DISPLAY\B\1"),
        ];

        let error = resolve_saved_display_source(
            r"\\.\DISPLAY3",
            "",
            &[r"DISPLAY\A\1".to_string(), r"DISPLAY\B\1".to_string()],
            &active,
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains(r"\\.\DISPLAY3"));
        assert!(error.contains("重新分配"));
        assert!(error.contains("设置 > 系统 > 显示"));
        assert!(error.contains("以管理员身份重新启动"));
    }

    #[test]
    fn recorded_path_does_not_fall_back_to_a_reused_gdi_number() {
        let active = [
            // 旧编号 DISPLAY2 已被另一台显示器占用；原显示器（记录的设备路径）不在活动路径中。
            active_source(r"\\.\DISPLAY2", r"\\?\DISPLAY#OTHER#", r"DISPLAY\OTHER\1"),
        ];

        let error = resolve_saved_display_source(
            r"\\.\DISPLAY2",
            PHYSICAL_PATH,
            &[PHYSICAL_INSTANCE.to_string()],
            &active,
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains(PHYSICAL_PATH));
        assert!(error.contains("更新显卡驱动"));
        assert!(error.contains("重启 Windows"));
        assert!(error.contains("删除恢复记录文件"));
    }

    #[test]
    fn ambiguous_matches_are_rejected_instead_of_guessing() {
        let active = [
            active_source(r"\\.\DISPLAY1", PHYSICAL_PATH, PHYSICAL_INSTANCE),
            active_source(r"\\.\DISPLAY4", PHYSICAL_PATH, PHYSICAL_INSTANCE),
        ];

        let error = resolve_saved_display_source(
            r"\\.\DISPLAY2",
            PHYSICAL_PATH,
            &[PHYSICAL_INSTANCE.to_string()],
            &active,
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains("2 条活动显示路径"));
        assert!(error.contains("无法唯一确定"));
    }

    #[test]
    fn resolution_ignores_case_and_surrounding_whitespace() {
        let active = [active_source(
            r"\\.\DISPLAY1",
            &format!("  {PHYSICAL_PATH}  "),
            PHYSICAL_INSTANCE,
        )];

        let resolved = resolve_saved_display_source(
            r"\\.\DISPLAY2",
            &PHYSICAL_PATH.to_ascii_uppercase(),
            &[PHYSICAL_INSTANCE.to_string()],
            &active,
        )
        .unwrap();

        assert_eq!(resolved, r"\\.\DISPLAY1");
    }

    fn adapter_identity(
        gdi_device_name: &str,
        device_description: &str,
        instance_id: &str,
    ) -> ProbeMapping<DisplayAdapterIdentity> {
        ProbeMapping::Matched(DisplayAdapterIdentity {
            gdi_device_name: gdi_device_name.to_string(),
            device_description: device_description.to_string(),
            instance_id: instance_id.to_string(),
            registry_key: String::new(),
            state_flags: 0,
        })
    }

    #[test]
    fn amd_pci_display_source_is_accepted() {
        let adapter = adapter_identity(
            r"\\.\DISPLAY1",
            "AMD Radeon 780M Graphics",
            r"PCI\VEN_1002&DEV_1900&SUBSYS_B0161F4C",
        );

        validate_amd_display_source_identity(
            "S2719DGF",
            r"\\.\DISPLAY1",
            r"\\?\PCI#VEN_1002&DEV_1900&SUBSYS_B0161F4C#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            &adapter,
        )
        .unwrap();
    }

    #[test]
    fn virtual_display_source_is_rejected_with_recovery_steps() {
        let adapter = adapter_identity(
            r"\\.\DISPLAY6",
            "GameViewer Virtual Display Adapter",
            r"Root\GameViewerIddDriver",
        );

        let error = validate_amd_display_source_identity(
            "S2719DGF",
            r"\\.\DISPLAY6",
            r"\\?\ROOT#DISPLAY#0000#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            &adapter,
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains("GameViewer Virtual Display Adapter"));
        assert!(error.contains("虚拟显示适配器"));
        assert!(error.contains("设备管理器 > 显示适配器"));
        assert!(error.contains("重新打开 ValStretch"));
    }

    #[test]
    fn conflicting_ccd_and_gdi_adapter_identities_are_rejected() {
        let adapter = adapter_identity(
            r"\\.\DISPLAY1",
            "NVIDIA GeForce RTX",
            r"PCI\VEN_10DE&DEV_1234",
        );

        let error = validate_amd_display_source_identity(
            "Monitor",
            r"\\.\DISPLAY1",
            r"\\?\PCI#VEN_1002&DEV_1900#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            &adapter,
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains("身份冲突"));
        assert!(error.contains("未调用 AMD 驱动"));
    }

    #[test]
    fn missing_gdi_adapter_mapping_is_rejected() {
        let error = validate_amd_display_source_identity(
            "Monitor",
            r"\\.\DISPLAY3",
            r"\\?\PCI#VEN_1002&DEV_1900#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            &ProbeMapping::Failed("没有精确匹配".to_string()),
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains("GDI adapter 精确映射失败"));
        assert!(error.contains("未调用 AMD 驱动"));
    }
}
