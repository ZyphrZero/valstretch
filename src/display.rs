//! 桌面分辨率读取与切换。
//!
//! Windows 下使用 Win32 GDI 的 `EnumDisplaySettingsW` / `ChangeDisplaySettingsExW`；
//! 非 Windows 平台提供桩实现，方便在其它系统上编译/测试逻辑。

#[cfg(windows)]
mod imp {
    use anyhow::{anyhow, Result};
    use core::mem::size_of;
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TYPE, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
        DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    };

    /// 新建一个 DEVMODEW，仅把 dmSize 置为结构体大小（其余字段保持默认）。
    fn fresh_devmode() -> DEVMODEW {
        DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        }
    }

    /// 读取主显示器当前分辨率。
    pub fn get_current_resolution() -> Result<(u32, u32)> {
        unsafe {
            let mut dm = fresh_devmode();
            let ok = EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm);
            if ok.as_bool() {
                Ok((dm.dmPelsWidth, dm.dmPelsHeight))
            } else {
                Err(anyhow!("EnumDisplaySettingsW 调用失败"))
            }
        }
    }

    /// 将主显示器切换到指定分辨率（动态切换当前会话）。
    ///
    /// 等价于 NirCmd 的 `setdisplay W H 32`：直接调用 Win32
    /// `ChangeDisplaySettingsExW` 切换桌面分辨率。常用的 4:3 / 16:10 拉伸分辨率
    /// （如 1440x1080、1280x960）本就在驱动模式列表里，**无需**在显卡控制面板中
    /// 新增自定义分辨率。拉伸（铺满）由显示器 / GPU 对非原生信号的缩放完成。
    pub fn set_resolution(width: u32, height: u32) -> Result<()> {
        unsafe {
            // 先取当前 DEVMODE，保留刷新率/色深等字段，仅覆盖宽高。
            let mut dm = fresh_devmode();
            let _ = EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm);

            dm.dmPelsWidth = width;
            dm.dmPelsHeight = height;
            dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;

            // dwflags = 0：动态改变当前会话的显示模式（不持久化到注册表）。
            let result = ChangeDisplaySettingsExW(
                PCWSTR::null(),
                Some(&dm as *const DEVMODEW),
                None,
                CDS_TYPE(0),
                None,
            );

            if result == DISP_CHANGE_SUCCESSFUL {
                Ok(())
            } else {
                Err(anyhow!(
                    "切换到 {}x{} 失败 (返回码 {})。该分辨率不被显示器 / 驱动支持，请改用标准分辨率（如 1440x1080、1280x960）。",
                    width,
                    height,
                    result.0
                ))
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::Result;
    use std::sync::Mutex;

    // 非 Windows 平台用一个内存值模拟“当前分辨率”，仅用于编译与逻辑测试。
    static FAKE_RES: Mutex<(u32, u32)> = Mutex::new((1920, 1080));

    pub fn get_current_resolution() -> Result<(u32, u32)> {
        Ok(*FAKE_RES.lock().unwrap())
    }

    pub fn set_resolution(width: u32, height: u32) -> Result<()> {
        *FAKE_RES.lock().unwrap() = (width, height);
        log::info!("[stub] 设置分辨率为 {width}x{height}（非 Windows 平台仅模拟）");
        Ok(())
    }
}

pub use imp::{get_current_resolution, set_resolution};
