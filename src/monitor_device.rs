//! 禁用监视器路线专用的 Monitor PnP 设备状态控制。
//!
//! 批量路线先枚举设备管理器中全部 present Monitor，再按 instance ID 执行写操作。
//! 每次写入都会重新校验设备类，绝不操作 Display Adapter。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// cfgmgr32.h 的 CONFIGRET 返回码（十进制），与 windows crate 的 `CR_*` 常量一致。
///
/// 这里保留字面量而非直接引用 crate 常量，是为了让跨平台测试也能覆盖错误文案；
/// 对应关系由 Windows 侧 `configret_literals_match_windows_crate_constants` 锁定。
pub(crate) mod configret_codes {
    pub const INVALID_DEVNODE: u32 = 5;
    pub const NO_SUCH_DEVNODE: u32 = 13;
    pub const FAILURE: u32 = 19;
    pub const REMOVE_VETOED: u32 = 23;
    pub const DEVICE_NOT_THERE: u32 = 36;
    pub const NOT_DISABLEABLE: u32 = 40;
    pub const QUERY_VETOED: u32 = 42;
    pub const ACCESS_DENIED: u32 = 51;
}

/// 需要翻译 CONFIGRET 的 DevNode 操作；重试引导必须与操作方向一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DevNodeOperation {
    Disable,
    Enable,
    QueryStatus,
}

/// 把 CM_* DevNode API 的 CONFIGRET 返回码翻译成常量名、根因与用户引导。
///
/// `CM_Disable_DevNode` / `CM_Enable_DevNode` 不返回 veto 详情（无 PNP_VETO_TYPE
/// 出参），因此 CR_REMOVE_VETOED 只能归纳根因方向并明确说明该限制，不虚构具体来源。
pub(crate) fn describe_configret(code: u32, operation: DevNodeOperation) -> String {
    match code {
        configret_codes::INVALID_DEVNODE
        | configret_codes::NO_SUCH_DEVNODE
        | configret_codes::DEVICE_NOT_THERE => {
            let name = match code {
                configret_codes::INVALID_DEVNODE => "CR_INVALID_DEVNODE",
                configret_codes::NO_SUCH_DEVNODE => "CR_NO_SUCH_DEVNODE",
                _ => "CR_DEVICE_NOT_THERE",
            };
            format!(
                "CONFIGRET {code}（{name}，设备实例已失效）：Windows 显示拓扑已变化，此前记录的 Monitor 设备实例不再存在。\
                 请确认显示器线缆与接口连接稳定，在 ValStretch 中刷新显示模式后重试"
            )
        }
        configret_codes::FAILURE => {
            "CONFIGRET 19（CR_FAILURE，通用失败）：Windows 配置管理器未能完成该操作且未给出具体原因。\
             请重启 Windows 后重试；若持续出现，请更新显卡驱动后重试"
                .to_string()
        }
        configret_codes::REMOVE_VETOED => {
            let vetoed_what = match operation {
                DevNodeOperation::Disable => "对显示器的禁用",
                DevNodeOperation::Enable => "对显示器的启用",
                DevNodeOperation::QueryStatus => "显示器的状态读取",
            };
            let recovery = match operation {
                DevNodeOperation::Disable => {
                    "请关闭远程桌面、串流、录屏和游戏覆盖层等正在占用显示设备的软件，\
                     等待其他显示切换结束后重新启动 VALORANT 重试；反复出现时请重启 Windows 再启动游戏"
                }
                DevNodeOperation::Enable => {
                    "显示器当前仍处于禁用状态时，请在设备管理器中展开“监视器”手动启用它，或重启 Windows 恢复显示"
                }
                DevNodeOperation::QueryStatus => {
                    "请关闭占用显示设备的软件后重试；反复出现时请重启 Windows"
                }
            };
            format!(
                "CONFIGRET 23（CR_REMOVE_VETOED，操作被否决）：Windows 或某个正在运行的组件否决了{vetoed_what}；\
                 该接口不返回否决来源，无法进一步定位。{recovery}"
            )
        }
        configret_codes::NOT_DISABLEABLE => {
            "CONFIGRET 40（CR_NOT_DISABLEABLE，设备不可禁用）：该显示器或其驱动不允许禁用设备节点。\
             请更新显卡与显示器驱动后重试；若仍被拒绝，说明该显示器不支持禁用监视器路线"
                .to_string()
        }
        configret_codes::QUERY_VETOED => {
            "CONFIGRET 42（CR_QUERY_VETOED，查询被否决）：Windows 或某个正在运行的组件否决了设备状态查询；\
             该接口不返回否决来源。请关闭占用显示设备的软件后重试；反复出现时请重启 Windows"
                .to_string()
        }
        configret_codes::ACCESS_DENIED => {
            "CONFIGRET 51（CR_ACCESS_DENIED，权限不足）：当前进程没有完成该操作所需的管理员权限。\
             请以管理员身份重新启动 ValStretch，确认 UAC 提示通过后再试"
                .to_string()
        }
        other => format!(
            "CONFIGRET {other}（未归类返回码）：Windows 配置管理器返回了 ValStretch 未识别的错误码。\
             请重启 Windows 后重试；若持续出现，请更新显卡驱动，并在反馈时附上该错误码"
        ),
    }
}

/// Monitor devnode 当前状态。`devinst` 是短生命周期句柄，因此不对外暴露或持久化。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorDeviceState {
    pub instance_id: String,
    pub devnode_status: u32,
    pub problem_code: u32,
    pub started: bool,
    pub disableable: bool,
}

/// 只读查询并验证一个 Monitor instance ID。
pub fn query_monitor_state(instance_id: &str) -> Result<MonitorDeviceState> {
    imp::query_monitor_state(instance_id)
}

/// 枚举设备管理器中当前 present 的全部 Monitor devnode。
pub fn enumerate_present_monitors() -> Result<Vec<MonitorDeviceState>> {
    imp::enumerate_present_monitors()
}

/// 当前进程是否持有已提升的管理员令牌。
pub fn process_is_elevated() -> Result<bool> {
    imp::process_is_elevated()
}

/// 非持久地禁用一个已启动的 Monitor devnode，并等待状态生效。
///
/// 不使用 `CM_DISABLE_PERSIST`；重启系统不会主动保持本次禁用状态。
pub fn disable_monitor(instance_id: &str, timeout: Duration) -> Result<MonitorDeviceState> {
    crate::diagnostics::observe(
        "disable_monitor_verified",
        serde_json::json!({"instance_id": instance_id, "timeout_ms":timeout.as_millis()}),
        || imp::disable_monitor(instance_id, timeout),
    )
}

/// 启用同一 Monitor devnode，并等待它重新进入 started 状态。
pub fn enable_monitor(instance_id: &str, timeout: Duration) -> Result<MonitorDeviceState> {
    crate::diagnostics::observe(
        "enable_monitor_verified",
        serde_json::json!({"instance_id": instance_id, "timeout_ms":timeout.as_millis()}),
        || imp::enable_monitor(instance_id, timeout),
    )
}

/// 将事务前的 Monitor 状态与当前 present devnode 快照对齐。
///
/// `CM_Disable_DevNode` 未使用持久化标志，因此设备重启或重新枚举后，旧 instance ID
/// 不再 present 即表示本次禁用已无法继续作用于系统；这种状态不需要再次启用。仍然
/// present 且尚未 started 的原始活动设备才需要调用 `enable`。
pub(crate) fn restore_original_monitor_states<Enable>(
    original_states: &[MonitorDeviceState],
    present_states: &[MonitorDeviceState],
    mut enable: Enable,
) -> Vec<String>
where
    Enable: FnMut(&str) -> Result<()>,
{
    let mut errors = Vec::new();
    for original in original_states.iter().rev() {
        let current = present_states.iter().find(|current| {
            current
                .instance_id
                .eq_ignore_ascii_case(&original.instance_id)
        });
        match current {
            Some(current) if original.started && !current.started => {
                if let Err(error) = enable(&original.instance_id) {
                    errors.push(format!(
                        "重新启用 Monitor {} 失败: {error:#}",
                        original.instance_id
                    ));
                }
            }
            Some(current) if !original.started && current.started => errors.push(format!(
                "Monitor {} 在事务前未启动，恢复时却处于 started 状态",
                original.instance_id
            )),
            Some(_) => {}
            None => log::info!(
                "Monitor {} 已不再是当前 present devnode；本事务使用非持久禁用，设备重启或重新枚举后旧实例无需恢复",
                original.instance_id
            ),
        }
    }
    errors
}

#[cfg(windows)]
mod imp {
    use super::{describe_configret, DevNodeOperation, MonitorDeviceState};
    use anyhow::{bail, Context, Result};
    use std::mem::size_of;
    use std::time::{Duration, Instant};

    use windows::core::{Error as WindowsError, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Disable_DevNode, CM_Enable_DevNode, CM_Get_DevNode_Status, SetupDiCreateDeviceInfoList,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceInstanceIdW, SetupDiOpenDeviceInfoW, CM_DISABLE_UI_NOT_OK, CR_NEED_RESTART,
        CR_SUCCESS, DIGCF_PRESENT, DN_DISABLEABLE, DN_STARTED, GUID_DEVCLASS_MONITOR, HDEVINFO,
        SP_DEVINFO_DATA,
    };
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, HANDLE,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const STATUS_POLL_INTERVAL: Duration = Duration::from_millis(50);

    struct DeviceInfoSet(HDEVINFO);

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    impl Drop for DeviceInfoSet {
        fn drop(&mut self) {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }

    struct LocatedMonitor {
        _info_set: DeviceInfoSet,
        device_info: SP_DEVINFO_DATA,
    }

    pub(super) fn query_monitor_state(instance_id: &str) -> Result<MonitorDeviceState> {
        validate_instance_id(instance_id)?;
        unsafe {
            let located = locate_monitor(instance_id)?;
            state_from_devinst(instance_id, located.device_info.DevInst)
        }
    }

    pub(super) fn enumerate_present_monitors() -> Result<Vec<MonitorDeviceState>> {
        unsafe {
            let info_set = DeviceInfoSet(
                SetupDiGetClassDevsW(
                    Some(&GUID_DEVCLASS_MONITOR),
                    PCWSTR::null(),
                    None,
                    DIGCF_PRESENT,
                )
                .context("SetupDiGetClassDevsW(GUID_DEVCLASS_MONITOR) 失败")?,
            );
            let mut monitors = Vec::new();
            let mut index = 0u32;
            loop {
                let mut device_info = SP_DEVINFO_DATA {
                    cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                match SetupDiEnumDeviceInfo(info_set.0, index, &mut device_info) {
                    Ok(()) => {}
                    Err(error) if is_win32_error(&error, ERROR_NO_MORE_ITEMS.0) => break,
                    Err(error) => {
                        return Err(error)
                            .context(format!("SetupDiEnumDeviceInfo(index={index}) 失败"));
                    }
                }

                let instance_id = device_instance_id(info_set.0, &device_info)?;
                monitors.push(state_from_devinst(&instance_id, device_info.DevInst)?);
                index += 1;
            }
            monitors.sort_by_key(|monitor| monitor.instance_id.to_ascii_uppercase());
            Ok(monitors)
        }
    }

    pub(super) fn process_is_elevated() -> Result<bool> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
                .context("OpenProcessToken 失败")?;
            let token = OwnedHandle(token);
            let mut elevation = TOKEN_ELEVATION::default();
            let mut returned = 0u32;
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut returned,
            )
            .context("GetTokenInformation(TokenElevation) 失败")?;
            if returned < size_of::<TOKEN_ELEVATION>() as u32 {
                bail!("TokenElevation 返回无效大小 {returned}");
            }
            Ok(elevation.TokenIsElevated != 0)
        }
    }

    pub(super) fn disable_monitor(
        instance_id: &str,
        timeout: Duration,
    ) -> Result<MonitorDeviceState> {
        validate_timeout(timeout)?;
        let before = query_monitor_state(instance_id)?;
        if !before.started {
            bail!(
                "Monitor {instance_id} 当前未启动，拒绝把既有异常状态当作本次禁用成功（status={:#010x}, problem={}）",
                before.devnode_status,
                before.problem_code
            );
        }
        if !before.disableable {
            bail!(
                "Monitor {instance_id} 未报告 DN_DISABLEABLE，拒绝执行禁用（status={:#010x}）",
                before.devnode_status
            );
        }

        unsafe {
            let located = locate_monitor(instance_id)?;
            let result = CM_Disable_DevNode(located.device_info.DevInst, CM_DISABLE_UI_NOT_OK);
            crate::diagnostics::record(
                "monitor_api_return",
                serde_json::json!({"api":"CM_Disable_DevNode","instance_id":instance_id,"code":result.0}),
            );
            if result == CR_NEED_RESTART {
                bail!("禁用 Monitor {instance_id} 需要重启，已拒绝进入新路线");
            }
            if result != CR_SUCCESS {
                bail!(
                    "CM_Disable_DevNode({instance_id}) 失败：{}",
                    describe_configret(result.0, DevNodeOperation::Disable)
                );
            }
        }

        wait_for_state(instance_id, timeout, |state| !state.started, "停止")
    }

    pub(super) fn enable_monitor(
        instance_id: &str,
        timeout: Duration,
    ) -> Result<MonitorDeviceState> {
        validate_timeout(timeout)?;
        validate_instance_id(instance_id)?;
        unsafe {
            let located = locate_monitor(instance_id)?;
            let result = CM_Enable_DevNode(located.device_info.DevInst, 0);
            crate::diagnostics::record(
                "monitor_api_return",
                serde_json::json!({"api":"CM_Enable_DevNode","instance_id":instance_id,"code":result.0}),
            );
            if result == CR_NEED_RESTART {
                bail!("启用 Monitor {instance_id} 需要重启，自动恢复未完成");
            }
            if result != CR_SUCCESS {
                bail!(
                    "CM_Enable_DevNode({instance_id}) 失败：{}",
                    describe_configret(result.0, DevNodeOperation::Enable)
                );
            }
        }

        wait_for_state(instance_id, timeout, |state| state.started, "启动")
    }

    unsafe fn locate_monitor(instance_id: &str) -> Result<LocatedMonitor> {
        let instance_id_wide = wide_null(instance_id);
        let info_set = DeviceInfoSet(
            SetupDiCreateDeviceInfoList(None, None).context("SetupDiCreateDeviceInfoList 失败")?,
        );
        let mut device_info = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        SetupDiOpenDeviceInfoW(
            info_set.0,
            PCWSTR(instance_id_wide.as_ptr()),
            None,
            0,
            Some(&mut device_info),
        )
        .with_context(|| format!("SetupDiOpenDeviceInfoW({instance_id}) 失败"))?;

        if device_info.ClassGuid != GUID_DEVCLASS_MONITOR {
            bail!(
                "设备 {instance_id} 的 class GUID 为 {:?}，不是 Monitor class {:?}，拒绝操作",
                device_info.ClassGuid,
                GUID_DEVCLASS_MONITOR
            );
        }
        Ok(LocatedMonitor {
            _info_set: info_set,
            device_info,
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
        let length = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        let instance_id = String::from_utf16_lossy(&buffer[..length]);
        validate_instance_id(&instance_id)?;
        Ok(instance_id)
    }

    unsafe fn state_from_devinst(instance_id: &str, devinst: u32) -> Result<MonitorDeviceState> {
        let mut status = Default::default();
        let mut problem = Default::default();
        let result = CM_Get_DevNode_Status(&mut status, &mut problem, devinst, 0);
        if result != CR_SUCCESS {
            bail!(
                "CM_Get_DevNode_Status({instance_id}) 失败：{}",
                describe_configret(result.0, DevNodeOperation::QueryStatus)
            );
        }
        Ok(MonitorDeviceState {
            instance_id: instance_id.to_string(),
            devnode_status: status.0,
            problem_code: problem.0,
            started: status.0 & DN_STARTED.0 != 0,
            disableable: status.0 & DN_DISABLEABLE.0 != 0,
        })
    }

    fn wait_for_state(
        instance_id: &str,
        timeout: Duration,
        predicate: impl Fn(&MonitorDeviceState) -> bool,
        expected: &str,
    ) -> Result<MonitorDeviceState> {
        let deadline = Instant::now() + timeout;
        let mut last = query_monitor_state(instance_id)?;
        while !predicate(&last) {
            if Instant::now() >= deadline {
                bail!(
                    "等待 Monitor {instance_id} {expected}超时（status={:#010x}, problem={}）",
                    last.devnode_status,
                    last.problem_code
                );
            }
            std::thread::sleep(
                STATUS_POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
            );
            last = query_monitor_state(instance_id)?;
        }
        Ok(last)
    }

    fn validate_instance_id(instance_id: &str) -> Result<()> {
        if instance_id.is_empty() {
            bail!("Monitor instance ID 不能为空");
        }
        if instance_id.contains('\0') {
            bail!("Monitor instance ID 包含 NUL");
        }
        Ok(())
    }

    fn validate_timeout(timeout: Duration) -> Result<()> {
        if timeout.is_zero() {
            bail!("Monitor 状态等待超时必须大于 0");
        }
        Ok(())
    }

    fn is_win32_error(error: &WindowsError, code: u32) -> bool {
        let expected = (0x8007_0000u32 | code) as i32;
        error.code().0 == expected
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_vetoed_disable_guidance_names_cause_and_recovery() {
        let text = describe_configret(configret_codes::REMOVE_VETOED, DevNodeOperation::Disable);

        assert!(text.contains("CONFIGRET 23"));
        assert!(text.contains("CR_REMOVE_VETOED"));
        assert!(text.contains("否决了对显示器的禁用"));
        assert!(text.contains("不返回否决来源"));
        assert!(text.contains("重新启动 VALORANT"));
    }

    #[test]
    fn remove_vetoed_enable_guidance_prioritizes_manual_recovery() {
        let text = describe_configret(configret_codes::REMOVE_VETOED, DevNodeOperation::Enable);

        assert!(text.contains("否决了对显示器的启用"));
        assert!(text.contains("设备管理器"));
        assert!(text.contains("重启 Windows"));
        assert!(!text.contains("重新启动 VALORANT"));
    }

    #[test]
    fn access_denied_guidance_requests_elevation() {
        let text = describe_configret(configret_codes::ACCESS_DENIED, DevNodeOperation::Disable);

        assert!(text.contains("CONFIGRET 51"));
        assert!(text.contains("CR_ACCESS_DENIED"));
        assert!(text.contains("管理员"));
    }

    #[test]
    fn stale_instance_guidance_covers_all_topology_codes() {
        for code in [
            configret_codes::INVALID_DEVNODE,
            configret_codes::NO_SUCH_DEVNODE,
            configret_codes::DEVICE_NOT_THERE,
        ] {
            let text = describe_configret(code, DevNodeOperation::QueryStatus);
            assert!(text.contains(&format!("CONFIGRET {code}")));
            assert!(text.contains("设备实例已失效"));
            assert!(text.contains("刷新显示模式"));
        }
    }

    #[test]
    fn not_disableable_guidance_states_route_limitation() {
        let text = describe_configret(configret_codes::NOT_DISABLEABLE, DevNodeOperation::Disable);

        assert!(text.contains("CR_NOT_DISABLEABLE"));
        assert!(text.contains("不支持禁用监视器路线"));
    }

    #[test]
    fn unknown_configret_keeps_the_raw_code() {
        let text = describe_configret(4711, DevNodeOperation::QueryStatus);

        assert!(text.contains("CONFIGRET 4711"));
        assert!(text.contains("未归类返回码"));
    }

    #[cfg(windows)]
    #[test]
    fn configret_literals_match_windows_crate_constants() {
        use windows::Win32::Devices::DeviceAndDriverInstallation as d;

        assert_eq!(d::CR_INVALID_DEVNODE.0, configret_codes::INVALID_DEVNODE);
        assert_eq!(d::CR_NO_SUCH_DEVNODE.0, configret_codes::NO_SUCH_DEVNODE);
        assert_eq!(d::CR_FAILURE.0, configret_codes::FAILURE);
        assert_eq!(d::CR_REMOVE_VETOED.0, configret_codes::REMOVE_VETOED);
        assert_eq!(d::CR_DEVICE_NOT_THERE.0, configret_codes::DEVICE_NOT_THERE);
        assert_eq!(d::CR_NOT_DISABLEABLE.0, configret_codes::NOT_DISABLEABLE);
        assert_eq!(d::CR_QUERY_VETOED.0, configret_codes::QUERY_VETOED);
        assert_eq!(d::CR_ACCESS_DENIED.0, configret_codes::ACCESS_DENIED);
    }

    fn monitor(instance_id: &str, started: bool) -> MonitorDeviceState {
        MonitorDeviceState {
            instance_id: instance_id.to_string(),
            devnode_status: u32::from(started),
            problem_code: 0,
            started,
            disableable: started,
        }
    }

    #[test]
    fn restore_enables_only_originally_started_present_monitors() {
        let originals = [monitor("MONITOR-A", true), monitor("MONITOR-B", false)];
        let present = [monitor("monitor-a", false), monitor("monitor-b", false)];
        let mut enabled = Vec::new();

        let errors = restore_original_monitor_states(&originals, &present, |instance_id| {
            enabled.push(instance_id.to_string());
            Ok(())
        });

        assert!(errors.is_empty());
        assert_eq!(enabled, ["MONITOR-A"]);
    }

    #[test]
    fn restore_accepts_non_persistent_instances_removed_by_reboot() {
        let originals = [monitor("MONITOR-A", true), monitor("MONITOR-B", true)];
        let mut enabled = Vec::new();

        let errors = restore_original_monitor_states(&originals, &[], |instance_id| {
            enabled.push(instance_id.to_string());
            Ok(())
        });

        assert!(errors.is_empty());
        assert!(enabled.is_empty());
    }

    #[test]
    fn restore_preserves_real_enable_failures() {
        let originals = [monitor("MONITOR-A", true)];
        let present = [monitor("MONITOR-A", false)];

        let errors = restore_original_monitor_states(&originals, &present, |_| {
            anyhow::bail!("injected enable failure")
        });

        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("injected enable failure"));
    }

    #[test]
    fn restore_rejects_changes_to_an_originally_stopped_present_monitor() {
        let originals = [monitor("MONITOR-A", false)];
        let present = [monitor("MONITOR-A", true)];

        let errors = restore_original_monitor_states(&originals, &present, |_| Ok(()));

        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("事务前未启动"));
    }
}

#[cfg(not(windows))]
mod imp {
    use super::MonitorDeviceState;
    use anyhow::{bail, Result};
    use std::time::Duration;

    pub(super) fn query_monitor_state(_instance_id: &str) -> Result<MonitorDeviceState> {
        bail!("Monitor 设备控制仅支持 Windows")
    }

    pub(super) fn enumerate_present_monitors() -> Result<Vec<MonitorDeviceState>> {
        bail!("Monitor 设备枚举仅支持 Windows")
    }

    pub(super) fn process_is_elevated() -> Result<bool> {
        Ok(false)
    }

    pub(super) fn disable_monitor(
        _instance_id: &str,
        _timeout: Duration,
    ) -> Result<MonitorDeviceState> {
        bail!("Monitor 设备控制仅支持 Windows")
    }

    pub(super) fn enable_monitor(
        _instance_id: &str,
        _timeout: Duration,
    ) -> Result<MonitorDeviceState> {
        bail!("Monitor 设备控制仅支持 Windows")
    }
}
