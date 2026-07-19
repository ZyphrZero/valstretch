//! 桌面显示模式读取、切换与精确恢复。

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvailableDisplayMode {
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u32,
    pub display_frequency: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayModePersistence {
    Dynamic,
    Registry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayModeApplyResult {
    Applied(AvailableDisplayMode),
    RestartRequired(AvailableDisplayMode),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayModeSnapshot {
    pub gdi_device_name: String,
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u32,
    pub display_frequency: u32,
    pub display_flags: u32,
    pub orientation: u32,
    pub fixed_output: u32,
    pub position_x: i32,
    pub position_y: i32,
}

impl DisplayModeSnapshot {
    pub fn validate(&self) -> Result<()> {
        if self.gdi_device_name.is_empty() {
            bail!("显示模式缺少 GDI 设备名");
        }
        if self.width == 0 || self.height == 0 {
            bail!("显示模式分辨率无效: {}x{}", self.width, self.height);
        }
        if self.bits_per_pixel == 0 {
            bail!("显示模式色深无效: 0");
        }
        if self.display_frequency == 0 {
            bail!("显示模式刷新率无效: 0");
        }
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        AvailableDisplayMode, DisplayModeApplyResult, DisplayModePersistence, DisplayModeSnapshot,
    };
    use anyhow::{anyhow, bail, Context, Result};
    use core::mem::size_of;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::POINTL;
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY,
        DEVMODEW, DEVMODEW_0, DEVMODEW_0_1, DEVMODEW_1, DEVMODE_DISPLAY_FIXED_OUTPUT,
        DEVMODE_DISPLAY_ORIENTATION, DISP_CHANGE_RESTART, DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL,
        DM_DISPLAYFIXEDOUTPUT, DM_DISPLAYFLAGS, DM_DISPLAYFREQUENCY, DM_DISPLAYORIENTATION,
        DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION, ENUM_CURRENT_SETTINGS,
        ENUM_DISPLAY_SETTINGS_MODE,
    };

    fn fresh_devmode() -> DEVMODEW {
        DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_devmode(device: PCWSTR) -> Result<DEVMODEW> {
        unsafe {
            let mut mode = fresh_devmode();
            let ok = EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut mode);
            if ok.as_bool() {
                Ok(mode)
            } else {
                Err(anyhow!("EnumDisplaySettingsW 调用失败"))
            }
        }
    }

    fn snapshot_from_devmode(device_name: String, mode: &DEVMODEW) -> DisplayModeSnapshot {
        unsafe {
            let display = mode.Anonymous1.Anonymous2;
            DisplayModeSnapshot {
                gdi_device_name: device_name,
                width: mode.dmPelsWidth,
                height: mode.dmPelsHeight,
                bits_per_pixel: mode.dmBitsPerPel,
                display_frequency: mode.dmDisplayFrequency,
                display_flags: mode.Anonymous2.dmDisplayFlags,
                orientation: display.dmDisplayOrientation.0,
                fixed_output: display.dmDisplayFixedOutput.0,
                position_x: display.dmPosition.x,
                position_y: display.dmPosition.y,
            }
        }
    }

    fn available_mode_from_devmode(mode: &DEVMODEW) -> Result<AvailableDisplayMode> {
        let available = AvailableDisplayMode {
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            bits_per_pixel: mode.dmBitsPerPel,
            display_frequency: mode.dmDisplayFrequency,
        };
        if available.width == 0
            || available.height == 0
            || available.bits_per_pixel == 0
            || available.display_frequency == 0
        {
            bail!("当前显示模式包含无效的零值字段: {available:?}");
        }
        Ok(available)
    }

    fn enumerate_modes(device: PCWSTR) -> Result<Vec<AvailableDisplayMode>> {
        let mut modes = Vec::new();
        let mut index = 0u32;
        loop {
            let mut mode = fresh_devmode();
            let found = unsafe {
                EnumDisplaySettingsW(device, ENUM_DISPLAY_SETTINGS_MODE(index), &mut mode)
            };
            if !found.as_bool() {
                break;
            }
            if mode.dmPelsWidth > 0
                && mode.dmPelsHeight > 0
                && mode.dmBitsPerPel > 0
                && mode.dmDisplayFrequency > 0
            {
                modes.push(AvailableDisplayMode {
                    width: mode.dmPelsWidth,
                    height: mode.dmPelsHeight,
                    bits_per_pixel: mode.dmBitsPerPel,
                    display_frequency: mode.dmDisplayFrequency,
                });
            }
            index = index
                .checked_add(1)
                .context("EnumDisplaySettingsW 模式索引溢出")?;
        }
        if modes.is_empty() {
            bail!("EnumDisplaySettingsW 未返回任何可用显示模式");
        }
        modes.sort_by_key(|mode| {
            (
                mode.width,
                mode.height,
                mode.bits_per_pixel,
                mode.display_frequency,
            )
        });
        modes.dedup();
        Ok(modes)
    }

    pub fn get_current_resolution() -> Result<(u32, u32)> {
        let mode = read_devmode(PCWSTR::null())?;
        Ok((mode.dmPelsWidth, mode.dmPelsHeight))
    }

    pub fn get_primary_display_mode() -> Result<AvailableDisplayMode> {
        let mode = read_devmode(PCWSTR::null())?;
        available_mode_from_devmode(&mode)
    }

    pub fn get_display_mode(gdi_device_name: &str) -> Result<DisplayModeSnapshot> {
        if gdi_device_name.is_empty() {
            bail!("GDI 设备名不能为空");
        }
        let name = wide(gdi_device_name);
        let mode = read_devmode(PCWSTR(name.as_ptr()))?;
        let snapshot = snapshot_from_devmode(gdi_device_name.to_string(), &mode);
        snapshot.validate()?;
        Ok(snapshot)
    }

    pub fn enumerate_display_modes(gdi_device_name: &str) -> Result<Vec<AvailableDisplayMode>> {
        if gdi_device_name.is_empty() {
            bail!("GDI 设备名不能为空");
        }
        let name = wide(gdi_device_name);
        enumerate_modes(PCWSTR(name.as_ptr()))
    }

    pub fn enumerate_primary_display_modes() -> Result<Vec<AvailableDisplayMode>> {
        enumerate_modes(PCWSTR::null())
    }

    fn find_display_mode(
        device: PCWSTR,
        width: u32,
        height: u32,
        bits_per_pixel: u32,
        display_frequency: u32,
    ) -> Result<DEVMODEW> {
        let mut index = 0u32;
        loop {
            let mut mode = fresh_devmode();
            let found = unsafe {
                EnumDisplaySettingsW(device, ENUM_DISPLAY_SETTINGS_MODE(index), &mut mode)
            };
            if !found.as_bool() {
                bail!(
                    "驱动不存在精确显示模式 {width}x{height} {bits_per_pixel}bpp @{display_frequency}Hz"
                );
            }
            if mode.dmPelsWidth == width
                && mode.dmPelsHeight == height
                && mode.dmBitsPerPel == bits_per_pixel
                && mode.dmDisplayFrequency == display_frequency
            {
                return Ok(mode);
            }
            index = index
                .checked_add(1)
                .context("EnumDisplaySettingsW 模式索引溢出")?;
        }
    }

    pub fn validate_display_mode_for_device(
        gdi_device_name: &str,
        mode: AvailableDisplayMode,
    ) -> Result<()> {
        if gdi_device_name.is_empty() {
            bail!("GDI 设备名不能为空");
        }
        let name = wide(gdi_device_name);
        let device = PCWSTR(name.as_ptr());
        let devmode = find_display_mode(
            device,
            mode.width,
            mode.height,
            mode.bits_per_pixel,
            mode.display_frequency,
        )?;
        let result =
            unsafe { ChangeDisplaySettingsExW(device, Some(&devmode), None, CDS_TEST, None) };
        if result == DISP_CHANGE_SUCCESSFUL {
            Ok(())
        } else {
            bail!(
                "驱动拒绝测试显示模式 {}x{} {}bpp @{}Hz (ChangeDisplaySettingsExW 返回码 {})",
                mode.width,
                mode.height,
                mode.bits_per_pixel,
                mode.display_frequency,
                result.0
            )
        }
    }

    pub fn set_display_mode_for_device(
        gdi_device_name: &str,
        mode: AvailableDisplayMode,
    ) -> Result<DisplayModeSnapshot> {
        validate_display_mode_for_device(gdi_device_name, mode)?;
        let name = wide(gdi_device_name);
        let device = PCWSTR(name.as_ptr());
        let devmode = find_display_mode(
            device,
            mode.width,
            mode.height,
            mode.bits_per_pixel,
            mode.display_frequency,
        )?;
        unsafe {
            apply_devmode(
                device,
                &devmode,
                mode.width,
                mode.height,
                DisplayModePersistence::Dynamic,
            )?;
        }
        let actual = get_display_mode(gdi_device_name)?;
        if actual.width != mode.width
            || actual.height != mode.height
            || actual.bits_per_pixel != mode.bits_per_pixel
            || actual.display_frequency != mode.display_frequency
        {
            bail!("显示模式切换后验证不一致: expected={mode:?}, actual={actual:?}");
        }
        Ok(actual)
    }

    pub fn set_primary_display_mode(
        target: AvailableDisplayMode,
        persistence: DisplayModePersistence,
    ) -> Result<DisplayModeApplyResult> {
        let device = PCWSTR::null();
        let devmode = find_display_mode(
            device,
            target.width,
            target.height,
            target.bits_per_pixel,
            target.display_frequency,
        )?;
        let test_result =
            unsafe { ChangeDisplaySettingsExW(device, Some(&devmode), None, CDS_TEST, None) };
        if test_result != DISP_CHANGE_SUCCESSFUL {
            bail!(
                "驱动拒绝测试主显示模式 {}x{} {}bpp @{}Hz (ChangeDisplaySettingsExW 返回码 {})",
                target.width,
                target.height,
                target.bits_per_pixel,
                target.display_frequency,
                test_result.0
            );
        }

        let outcome =
            unsafe { apply_devmode(device, &devmode, target.width, target.height, persistence)? };
        if outcome == DevModeApplyOutcome::RestartRequired {
            return Ok(DisplayModeApplyResult::RestartRequired(target));
        }
        let actual = get_primary_display_mode()?;
        if actual != target {
            bail!("主显示模式切换后验证不一致: expected={target:?}, actual={actual:?}");
        }
        Ok(DisplayModeApplyResult::Applied(actual))
    }

    pub fn set_resolution(width: u32, height: u32) -> Result<()> {
        unsafe {
            let mut mode = read_devmode(PCWSTR::null())?;
            mode.dmPelsWidth = width;
            mode.dmPelsHeight = height;
            mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
            apply_devmode(
                PCWSTR::null(),
                &mode,
                width,
                height,
                DisplayModePersistence::Dynamic,
            )
            .map(|_| ())
        }
    }

    pub fn set_resolution_for_device(
        gdi_device_name: &str,
        width: u32,
        height: u32,
    ) -> Result<DisplayModeSnapshot> {
        if width == 0 || height == 0 {
            bail!("目标分辨率无效: {width}x{height}");
        }
        let name = wide(gdi_device_name);
        unsafe {
            let mut mode = read_devmode(PCWSTR(name.as_ptr()))?;
            mode.dmPelsWidth = width;
            mode.dmPelsHeight = height;
            mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY;
            apply_devmode(
                PCWSTR(name.as_ptr()),
                &mode,
                width,
                height,
                DisplayModePersistence::Dynamic,
            )?;
        }
        let actual = get_display_mode(gdi_device_name)?;
        if actual.width != width || actual.height != height {
            bail!(
                "驱动报告切换成功，但实际分辨率为 {}x{}，目标为 {width}x{height}",
                actual.width,
                actual.height
            );
        }
        Ok(actual)
    }

    pub fn restore_display_mode(snapshot: &DisplayModeSnapshot) -> Result<()> {
        snapshot.validate()?;
        let name = wide(&snapshot.gdi_device_name);
        unsafe {
            let mut mode = fresh_devmode();
            mode.dmBitsPerPel = snapshot.bits_per_pixel;
            mode.dmPelsWidth = snapshot.width;
            mode.dmPelsHeight = snapshot.height;
            mode.dmDisplayFrequency = snapshot.display_frequency;
            mode.Anonymous1 = DEVMODEW_0 {
                Anonymous2: DEVMODEW_0_1 {
                    dmPosition: POINTL {
                        x: snapshot.position_x,
                        y: snapshot.position_y,
                    },
                    dmDisplayOrientation: DEVMODE_DISPLAY_ORIENTATION(snapshot.orientation),
                    dmDisplayFixedOutput: DEVMODE_DISPLAY_FIXED_OUTPUT(snapshot.fixed_output),
                },
            };
            mode.Anonymous2 = DEVMODEW_1 {
                dmDisplayFlags: snapshot.display_flags,
            };
            mode.dmFields = DM_PELSWIDTH
                | DM_PELSHEIGHT
                | DM_BITSPERPEL
                | DM_DISPLAYFREQUENCY
                | DM_DISPLAYFLAGS
                | DM_DISPLAYORIENTATION
                | DM_DISPLAYFIXEDOUTPUT
                | DM_POSITION;
            apply_devmode(
                PCWSTR(name.as_ptr()),
                &mode,
                snapshot.width,
                snapshot.height,
                DisplayModePersistence::Dynamic,
            )?;
        }

        let actual = get_display_mode(&snapshot.gdi_device_name)?;
        if actual != *snapshot {
            bail!("显示模式恢复后验证不一致: expected={snapshot:?}, actual={actual:?}");
        }
        Ok(())
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum DevModeApplyOutcome {
        Applied,
        RestartRequired,
        Failed(i32),
    }

    fn persistence_flags(persistence: DisplayModePersistence) -> CDS_TYPE {
        match persistence {
            DisplayModePersistence::Dynamic => CDS_TYPE(0),
            DisplayModePersistence::Registry => CDS_UPDATEREGISTRY,
        }
    }

    fn classify_apply_result(
        result: i32,
        persistence: DisplayModePersistence,
    ) -> DevModeApplyOutcome {
        if result == DISP_CHANGE_SUCCESSFUL.0 {
            DevModeApplyOutcome::Applied
        } else if result == DISP_CHANGE_RESTART.0 && persistence == DisplayModePersistence::Registry
        {
            DevModeApplyOutcome::RestartRequired
        } else {
            DevModeApplyOutcome::Failed(result)
        }
    }

    unsafe fn apply_devmode(
        device: PCWSTR,
        mode: &DEVMODEW,
        width: u32,
        height: u32,
        persistence: DisplayModePersistence,
    ) -> Result<DevModeApplyOutcome> {
        let flags = persistence_flags(persistence);
        let result =
            ChangeDisplaySettingsExW(device, Some(mode as *const DEVMODEW), None, flags, None);
        match classify_apply_result(result.0, persistence) {
            DevModeApplyOutcome::Failed(code) => Err(anyhow!(
                "切换到 {width}x{height} 失败 (ChangeDisplaySettingsExW 返回码 {})",
                code
            )),
            outcome => Ok(outcome),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn persistence_maps_to_the_expected_win32_flags() {
            assert_eq!(persistence_flags(DisplayModePersistence::Dynamic).0, 0);
            assert_eq!(
                persistence_flags(DisplayModePersistence::Registry),
                CDS_UPDATEREGISTRY
            );
        }

        #[test]
        fn registry_restart_is_distinct_from_success_and_failure() {
            assert_eq!(
                classify_apply_result(DISP_CHANGE_SUCCESSFUL.0, DisplayModePersistence::Registry),
                DevModeApplyOutcome::Applied
            );
            assert_eq!(
                classify_apply_result(DISP_CHANGE_RESTART.0, DisplayModePersistence::Registry),
                DevModeApplyOutcome::RestartRequired
            );
            assert_eq!(
                classify_apply_result(DISP_CHANGE_RESTART.0, DisplayModePersistence::Dynamic),
                DevModeApplyOutcome::Failed(DISP_CHANGE_RESTART.0)
            );
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{
        AvailableDisplayMode, DisplayModeApplyResult, DisplayModePersistence, DisplayModeSnapshot,
    };
    use anyhow::{bail, Result};
    use std::sync::{LazyLock, Mutex};

    static FAKE_MODE: LazyLock<Mutex<DisplayModeSnapshot>> = LazyLock::new(|| {
        Mutex::new(DisplayModeSnapshot {
            gdi_device_name: r"\\.\DISPLAY1".to_string(),
            width: 1920,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 60,
            display_flags: 0,
            orientation: 0,
            fixed_output: 0,
            position_x: 0,
            position_y: 0,
        })
    });

    pub fn get_current_resolution() -> Result<(u32, u32)> {
        let mode = FAKE_MODE.lock().unwrap();
        Ok((mode.width, mode.height))
    }

    pub fn get_primary_display_mode() -> Result<AvailableDisplayMode> {
        bail!("主显示器模式读取仅支持 Windows")
    }

    pub fn get_display_mode(gdi_device_name: &str) -> Result<DisplayModeSnapshot> {
        let mode = FAKE_MODE.lock().unwrap().clone();
        anyhow::ensure!(
            mode.gdi_device_name.eq_ignore_ascii_case(gdi_device_name),
            "模拟显示器不存在: {gdi_device_name}"
        );
        Ok(mode)
    }

    pub fn enumerate_display_modes(gdi_device_name: &str) -> Result<Vec<AvailableDisplayMode>> {
        let mode = get_display_mode(gdi_device_name)?;
        Ok(vec![AvailableDisplayMode {
            width: mode.width,
            height: mode.height,
            bits_per_pixel: mode.bits_per_pixel,
            display_frequency: mode.display_frequency,
        }])
    }

    pub fn enumerate_primary_display_modes() -> Result<Vec<AvailableDisplayMode>> {
        bail!("主显示器模式枚举仅支持 Windows")
    }

    pub fn validate_display_mode_for_device(
        gdi_device_name: &str,
        mode: AvailableDisplayMode,
    ) -> Result<()> {
        let available = enumerate_display_modes(gdi_device_name)?;
        anyhow::ensure!(available.contains(&mode), "模拟驱动不存在目标显示模式");
        Ok(())
    }

    pub fn set_display_mode_for_device(
        gdi_device_name: &str,
        target: AvailableDisplayMode,
    ) -> Result<DisplayModeSnapshot> {
        validate_display_mode_for_device(gdi_device_name, target)?;
        let mut mode = FAKE_MODE.lock().unwrap();
        mode.width = target.width;
        mode.height = target.height;
        mode.bits_per_pixel = target.bits_per_pixel;
        mode.display_frequency = target.display_frequency;
        Ok(mode.clone())
    }

    pub fn set_primary_display_mode(
        _target: AvailableDisplayMode,
        _persistence: DisplayModePersistence,
    ) -> Result<DisplayModeApplyResult> {
        bail!("主显示器模式切换仅支持 Windows")
    }

    pub fn set_resolution(width: u32, height: u32) -> Result<()> {
        let mut mode = FAKE_MODE.lock().unwrap();
        mode.width = width;
        mode.height = height;
        Ok(())
    }

    pub fn set_resolution_for_device(
        gdi_device_name: &str,
        width: u32,
        height: u32,
    ) -> Result<DisplayModeSnapshot> {
        let mut mode = FAKE_MODE.lock().unwrap();
        anyhow::ensure!(
            mode.gdi_device_name.eq_ignore_ascii_case(gdi_device_name),
            "模拟显示器不存在: {gdi_device_name}"
        );
        mode.width = width;
        mode.height = height;
        Ok(mode.clone())
    }

    pub fn restore_display_mode(snapshot: &DisplayModeSnapshot) -> Result<()> {
        snapshot.validate()?;
        *FAKE_MODE.lock().unwrap() = snapshot.clone();
        Ok(())
    }
}

pub use imp::{
    enumerate_display_modes, enumerate_primary_display_modes, get_current_resolution,
    get_display_mode, get_primary_display_mode, restore_display_mode, set_display_mode_for_device,
    set_primary_display_mode, set_resolution, set_resolution_for_device,
    validate_display_mode_for_device,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_rejects_zero_refresh_rate() {
        let snapshot = DisplayModeSnapshot {
            gdi_device_name: r"\\.\DISPLAY1".to_string(),
            width: 1920,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 0,
            display_flags: 0,
            orientation: 0,
            fixed_output: 0,
            position_x: 0,
            position_y: 0,
        };
        assert!(snapshot
            .validate()
            .unwrap_err()
            .to_string()
            .contains("刷新率"));
    }
}
