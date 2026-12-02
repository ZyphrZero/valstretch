//! 独立屏幕通知窗口（VS-Toast）：按实际窗口 DPI 定位、置顶不抢焦点、悬停暂停倒计时。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::ComponentHandle;

use crate::{AppWindow, ToastWindow};

use super::settings_panel::current_settings;

pub(crate) const TOAST_WIDTH: f32 = 420.0;
pub(crate) const TOAST_HEIGHT: f32 = 76.0;
const TOAST_MARGIN: f32 = 24.0;
const TOAST_TIMEOUT_TICK: Duration = Duration::from_millis(50);

pub(crate) fn bind_callbacks(ui: &AppWindow, toast: &ToastWindow) {
    let toast_gen = Arc::new(AtomicU64::new(0));
    let toast_hovered = Arc::new(AtomicBool::new(false));
    {
        let hovered = toast_hovered.clone();
        toast.on_hover_state_changed(move |value| {
            hovered.store(value, Ordering::Relaxed);
        });
    }
    {
        let toast_weak = toast.as_weak();
        let ui_weak = ui.as_weak();
        let gen = toast_gen.clone();
        let hovered = toast_hovered.clone();
        ui.on_show_toast(move |msg, kind| {
            let Some(toast) = toast_weak.upgrade() else {
                return;
            };
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let settings = match current_settings(&ui) {
                Ok(settings) => settings,
                Err(e) => {
                    log::error!("配置校验失败，跳过通知: {e:#}");
                    return;
                }
            };
            let pos = settings.notify_position;
            let dur_secs = settings.notify_duration_secs as u64;
            let myg = gen.fetch_add(1, Ordering::SeqCst) + 1;
            hovered.store(false, Ordering::Relaxed);
            toast.set_text(msg);
            toast.set_kind(kind);
            toast.set_shown(false);
            let toast_height = toast.get_required_height().max(TOAST_HEIGHT);
            toast
                .window()
                .set_size(slint::LogicalSize::new(TOAST_WIDTH, toast_height));
            let _ = toast.show();

            // winit 异步创建原生 HWND；待按标题找到 HWND 并一次性完成定位和
            // NOACTIVATE/TOOLWINDOW 样式后再揭示内容，避免默认位置闪现。
            let toast_weak = toast.as_weak();
            let gen_reveal = gen.clone();
            let hovered_reveal = hovered.clone();
            std::thread::spawn(move || {
                let mut ready = false;
                for _ in 0..400 {
                    if gen_reveal.load(Ordering::SeqCst) != myg {
                        return;
                    }
                    if show_toast_win(pos, toast_height) {
                        ready = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if !ready {
                    log::warn!("通知窗口在 2 秒内未完成原生初始化，取消本次通知");
                    hide_toast_win();
                    return;
                }
                if gen_reveal.load(Ordering::SeqCst) != myg {
                    return;
                }
                let toast_weak_show = toast_weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(t) = toast_weak_show.upgrade() {
                        t.set_shown(true);
                    }
                });

                let duration = Duration::from_millis(dur_secs.saturating_mul(1000));
                if wait_for_toast_timeout(&gen_reveal, myg, &hovered_reveal, duration) {
                    hide_toast_win();
                    let _ = toast_weak.upgrade_in_event_loop(|t| t.set_shown(false));
                }
            });
        });
    }
    {
        let toast_weak = toast.as_weak();
        let gen = toast_gen.clone();
        toast.on_dismiss(move || {
            gen.fetch_add(1, Ordering::SeqCst);
            hide_toast_win();
            if let Some(t) = toast_weak.upgrade() {
                t.set_shown(false);
            }
        });
    }
}

pub(crate) fn toast_timeout_remaining(
    remaining: Duration,
    elapsed: Duration,
    hovered: bool,
) -> Duration {
    if hovered {
        remaining
    } else {
        remaining.saturating_sub(elapsed)
    }
}

fn wait_for_toast_timeout(
    generation: &AtomicU64,
    expected_generation: u64,
    hovered: &AtomicBool,
    duration: Duration,
) -> bool {
    let mut remaining = duration;
    let mut last_tick = Instant::now();

    while !remaining.is_zero() {
        if generation.load(Ordering::SeqCst) != expected_generation {
            return false;
        }
        std::thread::sleep(TOAST_TIMEOUT_TICK.min(remaining));
        let now = Instant::now();
        remaining = toast_timeout_remaining(
            remaining,
            now.saturating_duration_since(last_tick),
            hovered.load(Ordering::Relaxed),
        );
        last_tick = now;
    }

    generation.load(Ordering::SeqCst) == expected_generation
}

#[cfg(windows)]
pub(crate) fn toast_position(
    pos: i32,
    area: windows::Win32::Foundation::RECT,
    w: i32,
    h: i32,
    m: i32,
) -> (i32, i32) {
    let aw = area.right - area.left;
    match pos {
        1 => (area.right - w - m, area.top + m),
        2 => (area.left + m, area.bottom - h - m),
        3 => (area.left + m, area.top + m),
        4 => (area.left + (aw - w) / 2, area.top + m),
        5 => (area.left + (aw - w) / 2, area.bottom - h - m),
        _ => (area.right - w - m, area.bottom - h - m),
    }
}

#[cfg(windows)]
pub(crate) fn toast_physical_metrics(dpi: u32, logical_height: f32) -> (i32, i32, i32) {
    let scale = dpi as f32 / 96.0;
    (
        (TOAST_WIDTH * scale).round() as i32,
        (logical_height.max(TOAST_HEIGHT) * scale).round() as i32,
        (TOAST_MARGIN * scale).round() as i32,
    )
}

#[cfg(windows)]
fn show_toast_win(pos: i32, logical_height: f32) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE,
        HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WS_EX_APPWINDOW,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    let title: Vec<u16> = "VS-Toast"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = match unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
        Ok(hwnd) if !hwnd.0.is_null() => hwnd,
        _ => return false,
    };

    unsafe {
        // 必须在原生窗口就绪后按实际显示器 DPI 换算物理尺寸，避免高 DPI 下内容被裁剪。
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            return false;
        }
        let (w, h, m) = toast_physical_metrics(dpi, logical_height);
        let (x, y) = toast_position(pos, monitor_info.rcWork, w, h, m);

        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        // 清除 WS_EX_APPWINDOW 并叠加 NOACTIVATE + TOOLWINDOW，防止抢游戏焦点或进入任务栏。
        let want = (WS_EX_NOACTIVATE.0 as isize) | (WS_EX_TOOLWINDOW.0 as isize);
        let new_ex = (ex & !(WS_EX_APPWINDOW.0 as isize)) | want;
        if new_ex != ex {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
    }
    true
}

#[cfg(windows)]
fn hide_toast_win() {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, ShowWindow, SW_HIDE};
    let title: Vec<u16> = "VS-Toast"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

#[cfg(not(windows))]
fn show_toast_win(_pos: i32, _logical_height: f32) -> bool {
    true
}

#[cfg(not(windows))]
fn hide_toast_win() {}
