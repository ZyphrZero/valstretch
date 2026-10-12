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

impl AvailableDisplayMode {
    #[cfg(any(windows, test))]
    fn matches_applied_target(&self, actual: &DisplayModeSnapshot) -> bool {
        self.width == actual.width
            && self.height == actual.height
            && self.bits_per_pixel == actual.bits_per_pixel
            && windows_applied_frequency_matches(self.display_frequency, actual.display_frequency)
    }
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

    #[cfg(any(windows, test))]
    fn matches_restore_target(&self, actual: &Self) -> bool {
        if !windows_frequency_matches(self.display_frequency, actual.display_frequency) {
            return false;
        }
        let mut expected = self.clone();
        let mut actual = actual.clone();

        // NVIDIA may report the effective scaling policy here (for example,
        // DEFAULT as STRETCH) even after accepting the requested desktop mode. Windows
        // can also expose the same fractional refresh rate through adjacent integers.
        expected.fixed_output = 0;
        actual.fixed_output = 0;
        expected.display_frequency = 0;
        actual.display_frequency = 0;
        expected == actual
    }
}

#[cfg(any(windows, test))]
fn windows_frequency_matches(expected: u32, actual: u32) -> bool {
    expected == actual || (expected >= 23 && actual >= 23 && expected.abs_diff(actual) == 1)
}

/// Windows may enumerate a fractional rate by its rounded nominal value while
/// reporting the active mode by the truncated value, for example 60 Hz and 59 Hz.
pub(crate) fn windows_applied_frequency_matches(expected: u32, actual: u32) -> bool {
    expected == actual
        || (expected >= 24 && actual >= 23 && actual.checked_add(1) == Some(expected))
}

#[cfg(windows)]
mod imp {
    use super::{AvailableDisplayMode, DisplayModeSnapshot};
    use anyhow::{anyhow, bail, Context, Result};
    use core::mem::size_of;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::POINTL;
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TEST, CDS_TYPE, DEVMODEW, DEVMODEW_0,
        DEVMODEW_0_1, DEVMODEW_1, DEVMODE_DISPLAY_FIXED_OUTPUT, DEVMODE_DISPLAY_ORIENTATION,
        DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL, DM_DISPLAYFLAGS, DM_DISPLAYFREQUENCY,
        DM_DISPLAYORIENTATION, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION, ENUM_CURRENT_SETTINGS,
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
                Err(anyhow!(
                    "Windows 未返回显示模式（EnumDisplaySettingsW 返回 FALSE）"
                ))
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

    pub fn get_current_resolution() -> Result<(u32, u32)> {
        let mode = read_devmode(PCWSTR::null())?;
        Ok((mode.dmPelsWidth, mode.dmPelsHeight))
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
        let device = PCWSTR(name.as_ptr());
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

    fn find_restore_display_mode(
        device: PCWSTR,
        width: u32,
        height: u32,
        bits_per_pixel: u32,
        display_frequency: u32,
    ) -> Result<DEVMODEW> {
        let mut refresh_alias = None;
        let mut index = 0u32;
        loop {
            let mut mode = fresh_devmode();
            let found = unsafe {
                EnumDisplaySettingsW(device, ENUM_DISPLAY_SETTINGS_MODE(index), &mut mode)
            };
            if !found.as_bool() {
                return refresh_alias.with_context(|| {
                    format!(
                        "驱动不存在可恢复的显示模式 {width}x{height} {bits_per_pixel}bpp @{display_frequency}Hz"
                    )
                });
            }
            if mode.dmPelsWidth == width
                && mode.dmPelsHeight == height
                && mode.dmBitsPerPel == bits_per_pixel
            {
                if mode.dmDisplayFrequency == display_frequency {
                    return Ok(mode);
                }
                if refresh_alias.is_none()
                    && super::windows_frequency_matches(display_frequency, mode.dmDisplayFrequency)
                {
                    refresh_alias = Some(mode);
                }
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
            apply_devmode(device, &devmode, mode.width, mode.height)?;
        }
        let actual = get_display_mode(gdi_device_name)?;
        if !mode.matches_applied_target(&actual) {
            bail!("显示模式切换后验证不一致: expected={mode:?}, actual={actual:?}");
        }
        if actual.display_frequency != mode.display_frequency {
            log::debug!(
                "Windows/显示驱动规范化了应用后的 dmDisplayFrequency: requested={}, actual={}",
                mode.display_frequency,
                actual.display_frequency,
            );
        }
        Ok(actual)
    }

    pub fn set_resolution(width: u32, height: u32) -> Result<()> {
        unsafe {
            let mut mode = read_devmode(PCWSTR::null())?;
            mode.dmPelsWidth = width;
            mode.dmPelsHeight = height;
            mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
            apply_devmode(PCWSTR::null(), &mode, width, height)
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
            apply_devmode(PCWSTR(name.as_ptr()), &mode, width, height)?;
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
        let current = get_display_mode(&snapshot.gdi_device_name).with_context(|| {
            format!(
                "Windows 当前无法读取原来的显示器（标识：{}）的分辨率。请确认该显示器已连接并通电，并在 Windows“设置 > 系统 > 显示”中可见；若看不到，请在“设备管理器 > 监视器”中启用对应设备。完成后以管理员身份重新启动 ValStretch 以重试恢复",
                snapshot.gdi_device_name
            )
        })?;
        crate::diagnostics::record(
            "display_restore_initial_readback",
            serde_json::json!({"expected":snapshot,"actual":current}),
        );
        if snapshot.matches_restore_target(&current) {
            log::info!(
                "{} 当前显示模式已经与事务前状态一致，无需重复提交恢复",
                snapshot.gdi_device_name
            );
            return Ok(());
        }

        let name = wide(&snapshot.gdi_device_name);
        unsafe {
            // 使用驱动当前枚举的规范模式作为基底，避免跨重启后重放已经失效的
            // dmDisplayFixedOutput 等驱动元数据。
            let mut mode = find_restore_display_mode(
                PCWSTR(name.as_ptr()),
                snapshot.width,
                snapshot.height,
                snapshot.bits_per_pixel,
                snapshot.display_frequency,
            )
            .with_context(|| {
                format!(
                    "无法为 {} 解析事务前的 {}x{} {}bpp @{}Hz 模式；请在 Windows“设置 > 系统 > 显示”中恢复该模式，确认显示器排列和方向后重新启动 ValStretch 以重试恢复",
                    snapshot.gdi_device_name,
                    snapshot.width,
                    snapshot.height,
                    snapshot.bits_per_pixel,
                    snapshot.display_frequency
                )
            })?;
            let driver_display = mode.Anonymous1.Anonymous2;
            mode.Anonymous1 = DEVMODEW_0 {
                Anonymous2: DEVMODEW_0_1 {
                    dmPosition: POINTL {
                        x: snapshot.position_x,
                        y: snapshot.position_y,
                    },
                    dmDisplayOrientation: DEVMODE_DISPLAY_ORIENTATION(snapshot.orientation),
                    dmDisplayFixedOutput: DEVMODE_DISPLAY_FIXED_OUTPUT(
                        driver_display.dmDisplayFixedOutput.0,
                    ),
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
                | DM_POSITION;
            apply_devmode(
                PCWSTR(name.as_ptr()),
                &mode,
                snapshot.width,
                snapshot.height,
            )
            .with_context(|| {
                format!(
                    "驱动拒绝恢复 {} 的事务前显示模式；请在 Windows“设置 > 系统 > 显示”中手动恢复到 {}x{} {}bpp @{}Hz，并检查显示器排列和方向，完成后重新启动 ValStretch 以重试事务恢复",
                    snapshot.gdi_device_name,
                    snapshot.width,
                    snapshot.height,
                    snapshot.bits_per_pixel,
                    snapshot.display_frequency
                )
            })?;
        }

        let actual = get_display_mode(&snapshot.gdi_device_name)?;
        crate::diagnostics::record(
            "display_restore_readback",
            serde_json::json!({"expected":snapshot,"actual":actual}),
        );
        if !snapshot.matches_restore_target(&actual) {
            bail!(
                "显示模式恢复后验证不一致: expected={snapshot:?}, actual={actual:?}。请在 Windows“设置 > 系统 > 显示”中为 {} 手动恢复到 {}x{} {}bpp @{}Hz，并检查显示器排列和方向；确认目标模式可用后，重新启动 ValStretch 以重试事务恢复",
                snapshot.gdi_device_name,
                snapshot.width,
                snapshot.height,
                snapshot.bits_per_pixel,
                snapshot.display_frequency,
            );
        }
        if actual.fixed_output != snapshot.fixed_output {
            log::warn!(
                "显示模式恢复时 NVIDIA/显示驱动规范化了 dmDisplayFixedOutput: requested={}, actual={}；关键桌面模式字段均已恢复，继续完成事务恢复",
                snapshot.fixed_output,
                actual.fixed_output,
            );
        }
        Ok(())
    }

    unsafe fn apply_devmode(
        device: PCWSTR,
        mode: &DEVMODEW,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let result = ChangeDisplaySettingsExW(
            device,
            Some(mode as *const DEVMODEW),
            None,
            CDS_TYPE(0),
            None,
        );
        crate::diagnostics::record(
            "display_api_return",
            serde_json::json!({"api":"ChangeDisplaySettingsExW","code":result.0,"width":width,"height":height}),
        );
        if result == DISP_CHANGE_SUCCESSFUL {
            Ok(())
        } else {
            Err(anyhow!(
                "切换到 {width}x{height} 失败 (ChangeDisplaySettingsExW 返回码 {})",
                result.0
            ))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{AvailableDisplayMode, DisplayModeSnapshot};
    use anyhow::Result;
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
    enumerate_display_modes, get_current_resolution, get_display_mode,
    validate_display_mode_for_device,
};

pub fn set_display_mode_for_device(
    gdi_device_name: &str,
    mode: AvailableDisplayMode,
) -> Result<DisplayModeSnapshot> {
    crate::diagnostics::observe(
        "set_display_mode_verified",
        serde_json::json!({"gdi_device_name":gdi_device_name,"requested":mode}),
        || imp::set_display_mode_for_device(gdi_device_name, mode),
    )
}

pub fn restore_display_mode(snapshot: &DisplayModeSnapshot) -> Result<()> {
    crate::diagnostics::observe(
        "restore_display_mode_verified",
        serde_json::json!({"requested":snapshot}),
        || imp::restore_display_mode(snapshot),
    )
}

pub fn set_resolution(width: u32, height: u32) -> Result<()> {
    crate::diagnostics::observe(
        "set_resolution_api_result",
        serde_json::json!({"width":width,"height":height}),
        || imp::set_resolution(width, height),
    )
}

pub fn set_resolution_for_device(
    gdi_device_name: &str,
    width: u32,
    height: u32,
) -> Result<DisplayModeSnapshot> {
    crate::diagnostics::observe(
        "set_resolution_for_device_verified",
        serde_json::json!({"gdi_device_name":gdi_device_name,"width":width,"height":height}),
        || imp::set_resolution_for_device(gdi_device_name, width, height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> DisplayModeSnapshot {
        DisplayModeSnapshot {
            gdi_device_name: r"\\.\DISPLAY1".to_string(),
            width: 1920,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
            display_flags: 0,
            orientation: 0,
            fixed_output: 0,
            position_x: 0,
            position_y: 0,
        }
    }

    #[test]
    fn restore_verification_accepts_driver_normalized_fixed_output() {
        let expected = sample_snapshot();
        let actual = DisplayModeSnapshot {
            fixed_output: 1,
            ..expected.clone()
        };

        assert!(expected.matches_restore_target(&actual));
    }

    #[test]
    fn restore_verification_accepts_windows_refresh_alias() {
        let expected = sample_snapshot();
        let actual = DisplayModeSnapshot {
            display_frequency: 239,
            ..expected.clone()
        };

        assert!(expected.matches_restore_target(&actual));
    }

    #[test]
    fn restore_verification_rejects_adjacent_non_display_frequencies() {
        let expected = DisplayModeSnapshot {
            display_frequency: 2,
            ..sample_snapshot()
        };
        let actual = DisplayModeSnapshot {
            display_frequency: 1,
            ..expected.clone()
        };

        assert!(!expected.matches_restore_target(&actual));
    }

    #[test]
    fn restore_verification_rejects_desktop_mode_mismatch() {
        let expected = sample_snapshot();
        let actual = DisplayModeSnapshot {
            display_frequency: 144,
            ..expected.clone()
        };

        assert!(!expected.matches_restore_target(&actual));
    }

    #[test]
    fn applied_mode_verification_accepts_windows_refresh_alias() {
        let expected = AvailableDisplayMode {
            width: 1280,
            height: 960,
            bits_per_pixel: 32,
            display_frequency: 60,
        };
        let actual = DisplayModeSnapshot {
            width: 1280,
            height: 960,
            display_frequency: 59,
            ..sample_snapshot()
        };

        assert!(expected.matches_applied_target(&actual));
    }

    #[test]
    fn applied_mode_verification_rejects_resolution_mismatch() {
        let expected = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 60,
        };
        let actual = DisplayModeSnapshot {
            width: 1280,
            height: 960,
            display_frequency: 59,
            ..sample_snapshot()
        };

        assert!(!expected.matches_applied_target(&actual));
    }

    #[test]
    fn snapshot_rejects_zero_refresh_rate() {
        let snapshot = DisplayModeSnapshot {
            display_frequency: 0,
            ..sample_snapshot()
        };
        assert!(snapshot
            .validate()
            .unwrap_err()
            .to_string()
            .contains("刷新率"));
    }
}
