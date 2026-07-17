//! 桌面显示模式读取、切换与精确恢复。

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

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
    use super::DisplayModeSnapshot;
    use anyhow::{anyhow, bail, Result};
    use core::mem::size_of;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::POINTL;
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TYPE, DEVMODEW, DEVMODEW_0,
        DEVMODEW_0_1, DEVMODEW_1, DEVMODE_DISPLAY_FIXED_OUTPUT, DEVMODE_DISPLAY_ORIENTATION,
        DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL, DM_DISPLAYFIXEDOUTPUT, DM_DISPLAYFLAGS,
        DM_DISPLAYFREQUENCY, DM_DISPLAYORIENTATION, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION,
        ENUM_CURRENT_SETTINGS,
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
            )?;
        }

        let actual = get_display_mode(&snapshot.gdi_device_name)?;
        if actual != *snapshot {
            bail!("显示模式恢复后验证不一致: expected={snapshot:?}, actual={actual:?}");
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
    use super::DisplayModeSnapshot;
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
    get_current_resolution, get_display_mode, restore_display_mode, set_resolution,
    set_resolution_for_device,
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
