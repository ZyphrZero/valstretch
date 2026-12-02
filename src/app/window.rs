//! 窗口基础设施：winit 软件渲染后端、嵌入字体、动画偏好、无边框拖拽/缩放、主题交叉淡化与文件夹/目录操作。

use std::cell::{Cell, RefCell};
#[cfg(windows)]
use std::ffi::OsString;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use vs::app_paths;
#[cfg(windows)]
use vs::display;
use vs::settings::Settings;

use crate::{AppWindow, ToastKind, ToastWindow};

use super::hotkeys::DriverHotkeyRuntime;
#[cfg(windows)]
use super::hotkeys::{
    cancel_driver_hotkey_edit, capture_driver_hotkey, hotkey_key_from_winit,
    hotkey_modifiers_from_winit,
};
use super::settings_panel::save_settings;
use super::tray::{hide_to_tray, quit_application, request_close, TrayState};
use super::{format_error_line, push_log, set_status, t, tr, AutoMonitorSlot, ManualMonitorSlot};

pub(crate) const MAIN_WINDOW_WIDTH: f32 = 400.0;
pub(crate) const THEME_CROSSFADE_DURATION: Duration = Duration::from_millis(160);
pub(crate) const THEME_CROSSFADE_FRAME: Duration = Duration::from_millis(8);
pub(crate) const PICK_FOLDER_HELPER_ARG: &str = "--valstretch-internal-pick-folder";
const FLUENT_ICON_FONT: &str = "Segoe Fluent Icons";
const MDL2_ICON_FONT: &str = "Segoe MDL2 Assets";

pub(crate) fn select_icon_font(has_fluent: bool, has_mdl2: bool) -> Option<&'static str> {
    if has_fluent {
        Some(FLUENT_ICON_FONT)
    } else if has_mdl2 {
        Some(MDL2_ICON_FONT)
    } else {
        None
    }
}

/// 固定软件渲染与无边框/Toast 原生窗口属性；必须在 `AppWindow::new()` 之前调用。
pub(crate) fn configure_slint_backend() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        use winit::platform::windows::WindowAttributesExtWindows;

        let backend = i_slint_backend_winit::Backend::builder()
            .with_renderer_name("software")
            .with_custom_application_handler(Box::new(UiAnimationPreferenceHandler))
            .with_window_attributes_hook(move |attributes| {
                if attributes.title == "VS-Toast" {
                    // 必须在创建 HWND 前设好跳过任务栏与不激活，防止首次 show() 闪现任务栏图标。
                    attributes.with_active(false).with_skip_taskbar(true)
                } else if attributes.title == "ValStretch" {
                    // 主窗口永久无边框，边缘缩放命中测试由 install_window_resize 子类提供。
                    attributes.with_decorations(false).with_resizable(true)
                } else {
                    attributes
                }
            })
            .build()?;
        slint::platform::set_platform(Box::new(backend))?;
    }
    #[cfg(not(windows))]
    slint::BackendSelector::new()
        .backend_name("winit-software".into())
        .select()?;

    Ok(())
}

/// 注册内嵌可变字体与 CJK 回落链，并返回可用的系统图标字体名称。
pub(crate) fn register_fonts_and_select_icon_font() -> Option<&'static str> {
    use slint::fontique_012::fontique;

    // Slint 1.19.1 使用 Fontique 0.12；shared_collection() 必须在创建窗口前完成注册。
    let mut collection = slint::fontique_012::shared_collection();

    let plus_jakarta = fontique::Blob::new(Arc::new(include_bytes!(
        "../../assets/fonts/PlusJakartaSans-VF.ttf"
    ) as &'static [u8]));
    let jetbrains_mono = fontique::Blob::new(Arc::new(include_bytes!(
        "../../assets/fonts/JetBrainsMono-VF.ttf"
    ) as &'static [u8]));
    collection.register_fonts(plus_jakarta, None);
    collection.register_fonts(jetbrains_mono, None);

    collection.load_system_fonts();
    let icon_font = select_icon_font(
        collection.family_id(FLUENT_ICON_FONT).is_some(),
        collection.family_id(MDL2_ICON_FONT).is_some(),
    );

    let hani = fontique::FallbackKey::new(fontique::Script::from_bytes(*b"Hani"), None);
    let chain: Vec<_> = [
        "PingFang SC",
        "Hiragino Sans GB",
        "Microsoft YaHei",
        "Microsoft YaHei UI",
    ]
    .into_iter()
    .filter_map(|name| collection.family_id(name))
    .collect();
    collection.append_fallbacks(hani, chain.into_iter());
    icon_font
}

pub(crate) fn initialize_window_metadata(
    ui: &AppWindow,
    toast: &ToastWindow,
    icon_font: Option<&'static str>,
) {
    if let Some(font) = icon_font {
        ui.set_icon_font(font.into());
        toast.set_icon_font(font.into());
        log::info!("图标字体已选择: {font}");
    } else {
        log::warn!(
            "系统缺少 Segoe Fluent Icons 和 Segoe MDL2 Assets，标题栏与提示图标无法正常显示。请先通过 Windows Update 安装系统更新；若问题仍存在，请以管理员身份运行 sfc /scannow 修复系统字体，重启 Windows 后再启动 ValStretch。"
        );
    }
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
}

pub(crate) fn bind_callbacks(
    ui: &AppWindow,
    toast: &ToastWindow,
    monitor_slot: &AutoMonitorSlot,
    monitor_disable_slot: &ManualMonitorSlot,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    {
        let ui_weak = ui.as_weak();
        ui.on_start_window_drag(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if let Err(error) = start_main_window_drag(ui.window()) {
                log::warn!(
                    "拖动无边框主窗口失败: {error:#}。请松开鼠标后从顶部空白区域重新拖动；若仍失败，请重启 ValStretch 后重试。"
                );
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_minimize_window(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.window().set_minimized(true);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let tray_state = tray_state.clone();
        ui.on_close_window(move || {
            if let Some(ui) = ui_weak.upgrade() {
                request_close(&ui, &monitor_slot, &monitor_disable_slot, &tray_state);
            }
        });
    }

    // 声明式高度约束在当前后端不会驱动 OS 窗口缩放，由回调按 easeOutCubic 缓动调整窗口高度。
    let anim_gen = Arc::new(AtomicU64::new(0));
    {
        let ui_weak = ui.as_weak();
        let anim_gen = anim_gen.clone();
        ui.on_resize_panel(move |h| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let floor = ui.get_window_height() as f32;
            let target = h.max(floor).max(120.0);

            let scale = ui.window().scale_factor();
            let cur = ui.window().size();
            let start = cur.height as f32 / scale;
            let start_w = cur.width as f32 / scale;

            if (target - start).abs() < 0.5 {
                ui.window()
                    .set_size(slint::LogicalSize::new(start_w, target));
                return;
            }

            let my_gen = anim_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let ui_weak_anim = ui.as_weak();
            let anim_gen_thread = anim_gen.clone();
            std::thread::spawn(move || {
                const STEPS: u32 = 11;
                const FRAME_MS: u64 = 16;
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let e = 1.0 - (1.0 - t).powi(3);
                    let cur_h = start + (target - start) * e;
                    if anim_gen_thread.load(Ordering::SeqCst) != my_gen {
                        return;
                    }
                    let _ = ui_weak_anim.upgrade_in_event_loop(move |ui| {
                        ui.window()
                            .set_size(slint::LogicalSize::new(start_w, cur_h));
                    });
                    std::thread::sleep(Duration::from_millis(FRAME_MS));
                }
            });
        });
    }

    let theme_anim_gen = Arc::new(AtomicU64::new(0));
    let theme_anim_timer: Rc<RefCell<Option<slint::Timer>>> = Rc::new(RefCell::new(None));
    {
        let toast_weak = toast.as_weak();
        let ui_weak = ui.as_weak();
        let theme_anim_gen = theme_anim_gen.clone();
        let theme_anim_timer = theme_anim_timer.clone();
        ui.on_theme_toggled(move |dark| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if ui.get_dark_mode() == dark {
                return;
            }

            let my_gen = theme_anim_gen.fetch_add(1, Ordering::SeqCst) + 1;

            // Slint 1.17.1+ 软件渲染器在透明窗口上保留圆角 alpha，可直接用于交叉淡化。
            let old_snapshot = match ui.window().take_snapshot() {
                Ok(buffer) => Some(buffer),
                Err(e) => {
                    log::warn!("明暗切换截图失败，使用直接切换: {e}");
                    None
                }
            };

            ui.invoke_sync_theme(dark, true);
            if let Some(t) = toast_weak.upgrade() {
                t.set_dark_mode(dark);
            }

            if let Some(old_snapshot) = old_snapshot {
                start_theme_crossfade(
                    &ui,
                    old_snapshot,
                    dark,
                    my_gen,
                    theme_anim_gen.clone(),
                    theme_anim_timer.clone(),
                );
            } else {
                finish_theme_transition(&ui, dark);
                save_settings(&ui);
            }
        });
    }

    {
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let tray_state = tray_state.clone();
        let ui_weak = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = ui_weak.upgrade() {
                if ui.get_close_to_tray() {
                    hide_to_tray(&ui);
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
            }
            quit_application(&monitor_slot, &monitor_disable_slot, &tray_state);
            slint::CloseRequestResponse::HideWindow
        });
    }

    #[cfg(windows)]
    {
        use i_slint_backend_winit::{EventResult, WinitWindowAccessor};
        use vs::driver_mode_hotkeys::HotkeyModifiers;

        let ui_weak = ui.as_weak();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let modifiers = Cell::new(HotkeyModifiers::NONE);
        ui.window().on_winit_window_event(move |_, event| {
            if matches!(event, winit::event::WindowEvent::CloseRequested) {
                if let Some(ui) = ui_weak.upgrade() {
                    request_close(&ui, &monitor_slot, &monitor_disable_slot, &tray_state);
                }
                return EventResult::PreventDefault;
            }
            if let winit::event::WindowEvent::ModifiersChanged(value) = event {
                modifiers.set(hotkey_modifiers_from_winit(value.state()));
            }
            if let winit::event::WindowEvent::KeyboardInput { event, .. } = event {
                if event.state.is_pressed() && !event.repeat {
                    if let Some(ui) = ui_weak.upgrade() {
                        if ui.get_driver_hotkey_dialog_visible() {
                            if event.physical_key
                                == winit::keyboard::PhysicalKey::Code(
                                    winit::keyboard::KeyCode::Escape,
                                )
                            {
                                cancel_driver_hotkey_edit(&ui, &driver_hotkey_state, &tray_state);
                            } else if let Some(key) = hotkey_key_from_winit(event) {
                                capture_driver_hotkey(
                                    &ui,
                                    &driver_hotkey_state,
                                    modifiers.get(),
                                    key,
                                );
                            }
                            return EventResult::PreventDefault;
                        }
                    }
                }
            }
            EventResult::Propagate
        });
    }
    #[cfg(not(windows))]
    let _ = driver_hotkey_state;
}

pub(crate) fn configure_initial_geometry_and_native_hooks(ui: &AppWindow, saved: &Settings) {
    let required_height: f32 = if saved.mode == 0 { 800.0 } else { 620.0 };
    let start_width = (saved.window_width as f32).max(MAIN_WINDOW_WIDTH);
    let start_height = required_height.max(saved.window_height as f32);
    ui.set_window_width(start_width.round() as i32);
    ui.set_window_height(start_height.round() as i32);
    ui.window()
        .set_size(slint::LogicalSize::new(start_width, start_height));
    center_window_on_current_display(ui.window());

    set_window_icon(ui.window());
    // winit 原生窗口进入事件循环后才实体化，延时 50ms 补一次居中、图标和边缘缩放子类。
    let ui_weak = ui.as_weak();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                center_window_on_current_display(ui.window());
                set_window_icon(ui.window());
                install_window_resize(&ui);
            }
        });
    });
}

#[cfg(windows)]
fn start_main_window_drag(window: &slint::Window) -> anyhow::Result<()> {
    use anyhow::Context;
    use i_slint_backend_winit::WinitWindowAccessor;

    window
        .with_winit_window(|winit_window| winit_window.drag_window())
        .context("主窗口尚未创建，无法开始系统窗口拖动")?
        .context("Windows 拒绝开始窗口拖动")
}

#[cfg(not(windows))]
fn start_main_window_drag(_window: &slint::Window) -> anyhow::Result<()> {
    anyhow::bail!("无边框窗口拖动仅支持 Windows 10 和 Windows 11")
}

thread_local! {
    static UI_ANIMATIONS_ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// 在每轮 winit 事件处理结束后重新应用「界面过渡动画」设置，覆盖后端按系统开关写入的 `MotionPreference`。
#[cfg(windows)]
struct UiAnimationPreferenceHandler;

#[cfg(windows)]
impl i_slint_backend_winit::CustomApplicationHandler for UiAnimationPreferenceHandler {
    fn about_to_wait(
        &mut self,
        _event_loop: &winit::event_loop::ActiveEventLoop,
    ) -> i_slint_backend_winit::EventResult {
        set_motion_preference(UI_ANIMATIONS_ENABLED.with(Cell::get));
        i_slint_backend_winit::EventResult::Propagate
    }
}

pub(crate) fn apply_ui_animation_preference(enabled: bool) {
    UI_ANIMATIONS_ENABLED.with(|value| value.set(enabled));
    set_motion_preference(enabled);
}

fn set_motion_preference(enabled: bool) {
    use i_slint_core::MotionPreference;

    let preference = if enabled {
        MotionPreference::NoPreference
    } else {
        MotionPreference::Reduced
    };
    let applied = i_slint_core::with_existing_context(|ctx| {
        if ctx.motion_preference() != preference {
            ctx.set_motion_preference(preference);
        }
    });
    if let Err(error) = applied {
        log::warn!(
            "无法应用界面过渡动画设置（{error}）；动画将跟随 Windows「动画效果」系统设置。请重启 ValStretch 后重试"
        );
    }
}

pub(crate) fn force_full_repaint(window: &slint::Window) {
    // 窗口隐藏后再显示时，通过 take_snapshot() 清空软件渲染器的局部重绘缓存再触发整帧重绘。
    let _ = window.take_snapshot();
    window.request_redraw();
}

fn start_theme_crossfade(
    ui: &AppWindow,
    old_snapshot: SharedPixelBuffer<Rgba8Pixel>,
    dark: bool,
    my_gen: u64,
    theme_anim_gen: Arc<AtomicU64>,
    theme_anim_timer: Rc<RefCell<Option<slint::Timer>>>,
) {
    if old_snapshot.width() == 0 || old_snapshot.height() == 0 {
        finish_theme_transition(ui, dark);
        save_settings(ui);
        return;
    }

    if let Some(timer) = theme_anim_timer.borrow_mut().take() {
        timer.stop();
    }

    ui.set_theme_transition_image(Image::from_rgba8(old_snapshot));
    ui.set_theme_transition_active(true);
    ui.set_theme_transition_progress(0.0);

    let ui_weak = ui.as_weak();
    let theme_anim_timer_cb = theme_anim_timer.clone();
    let started = Instant::now();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        THEME_CROSSFADE_FRAME,
        move || {
            let Some(ui) = ui_weak.upgrade() else {
                stop_theme_transition_timer(&theme_anim_timer_cb);
                return;
            };
            if theme_anim_gen.load(Ordering::SeqCst) != my_gen {
                stop_theme_transition_timer(&theme_anim_timer_cb);
                return;
            }

            let elapsed = started.elapsed();
            let progress =
                (elapsed.as_secs_f32() / THEME_CROSSFADE_DURATION.as_secs_f32()).min(1.0);
            let eased = progress * progress * (3.0 - 2.0 * progress);

            if progress >= 1.0 {
                finish_theme_transition(&ui, dark);
                save_settings(&ui);
                stop_theme_transition_timer(&theme_anim_timer_cb);
                return;
            }

            ui.set_theme_transition_progress(eased);
        },
    );

    *theme_anim_timer.borrow_mut() = Some(timer);
}

fn stop_theme_transition_timer(theme_anim_timer: &Rc<RefCell<Option<slint::Timer>>>) {
    if let Some(timer) = theme_anim_timer.borrow_mut().take() {
        timer.stop();
    }
}

fn finish_theme_transition(ui: &AppWindow, dark: bool) {
    if ui.get_dark_mode() != dark {
        ui.invoke_sync_theme(dark, true);
    }
    ui.set_theme_transition_active(false);
    ui.set_theme_transition_image(Image::default());
    ui.set_theme_transition_progress(0.0);
    ui.invoke_sync_theme_motion(false);
}

#[cfg(windows)]
fn win32_hwnd(window: &slint::Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;

    let handle_owner = window.window_handle();
    let raw = handle_owner.window_handle().ok()?.as_raw();
    match raw {
        RawWindowHandle::Win32(w) => Some(HWND(w.hwnd.get() as *mut core::ffi::c_void)),
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) fn restore_main_window(window: &slint::Window) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    let Some(hwnd) = win32_hwnd(window) else {
        return;
    };

    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
pub(crate) fn restore_main_window(_window: &slint::Window) {}

/// 无边框主窗口边缘拖拽缩放子类：在 6 逻辑像素边缘带返回 `HT*` 命中码，缩放结束时回写并持久化尺寸。
#[cfg(windows)]
fn install_window_resize(ui: &AppWindow) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, GetWindowRect, SetWindowLongPtrW, GWLP_WNDPROC, HTBOTTOM, HTBOTTOMLEFT,
        HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, WM_EXITSIZEMOVE,
        WM_NCHITTEST,
    };

    type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

    static ORIGINAL_PROC: AtomicUsize = AtomicUsize::new(0);
    static RESIZE_DONE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

    unsafe extern "system" fn main_window_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCHITTEST {
            let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok() {
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                let px = x - rect.left;
                let py = y - rect.top;
                if px >= 0 && py >= 0 && px < w && py < h {
                    let dpi = GetDpiForWindow(hwnd);
                    let dpi = if dpi == 0 { 96 } else { dpi as i32 };
                    let band = (dpi * 6 / 96).max(4);
                    let hit = if px <= band && py <= band {
                        HTTOPLEFT
                    } else if px >= w - band && py <= band {
                        HTTOPRIGHT
                    } else if px <= band && py >= h - band {
                        HTBOTTOMLEFT
                    } else if px >= w - band && py >= h - band {
                        HTBOTTOMRIGHT
                    } else if px <= band {
                        HTLEFT
                    } else if px >= w - band {
                        HTRIGHT
                    } else if py <= band {
                        HTTOP
                    } else if py >= h - band {
                        HTBOTTOM
                    } else {
                        HTCLIENT
                    };
                    return LRESULT(hit as isize);
                }
            }
        } else if msg == WM_EXITSIZEMOVE {
            if let Some(cb) = RESIZE_DONE.get() {
                cb();
            }
        }
        let prev = ORIGINAL_PROC.load(Ordering::SeqCst);
        if prev == 0 {
            return LRESULT(0);
        }
        let prev_proc: Proc = unsafe { std::mem::transmute::<usize, Proc>(prev) };
        unsafe { CallWindowProcW(Some(prev_proc), hwnd, msg, wparam, lparam) }
    }

    let Some(hwnd) = win32_hwnd(ui.window()) else {
        return;
    };

    let ui_weak = ui.as_weak();
    let on_done = move || {
        let weak = ui_weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                let size = ui.window().size();
                let scale = ui.window().scale_factor();
                let w = (size.width as f32 / scale).round() as i32;
                let h = (size.height as f32 / scale).round() as i32;
                if ui.get_window_width() != w || ui.get_window_height() != h {
                    ui.set_window_width(w);
                    ui.set_window_height(h);
                    save_settings(&ui);
                }
            }
        });
    };
    let _ = RESIZE_DONE.set(Box::new(on_done));

    unsafe {
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, main_window_proc as *const () as isize);
        if prev == 0 {
            log::warn!(
                "安装窗口边缘缩放子类失败（SetWindowLongPtrW 返回 0），窗口将保持固定大小。请重启 ValStretch 后重试。"
            );
            return;
        }
        ORIGINAL_PROC.store(prev as usize, Ordering::SeqCst);
    }
}

#[cfg(not(windows))]
fn install_window_resize(_ui: &AppWindow) {}

#[cfg(windows)]
fn center_window_on_current_display(window: &slint::Window) {
    let Ok((screen_w, screen_h)) = display::get_current_resolution() else {
        return;
    };
    let size = window.size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    let x = (screen_w as i32 - size.width as i32) / 2;
    let y = (screen_h as i32 - size.height as i32) / 2;
    window.set_position(slint::PhysicalPosition::new(x, y));
}

#[cfg(not(windows))]
fn center_window_on_current_display(_window: &slint::Window) {}

/// 从 exe 内嵌资源（资源 ID 1）加载窗口大小图标并经 `WM_SETICON` 应用到窗口。
#[cfg(windows)]
pub(crate) fn set_window_icon(window: &slint::Window) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON,
        LR_DEFAULTCOLOR, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
    };

    let Some(hwnd) = win32_hwnd(window) else {
        return;
    };

    unsafe {
        let Ok(module) = GetModuleHandleW(PCWSTR::null()) else {
            return;
        };
        let hinst = HINSTANCE(module.0);
        let (cx_big, cy_big) = (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
        let (cx_small, cy_small) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        let res = PCWSTR(std::ptr::without_provenance(1));
        for (kind, cx, cy) in [
            (ICON_BIG as usize, cx_big, cy_big),
            (ICON_SMALL as usize, cx_small, cy_small),
        ] {
            if let Ok(h) = LoadImageW(Some(hinst), res, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR) {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(kind)),
                    Some(LPARAM(h.0 as isize)),
                );
            }
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn set_window_icon(_window: &slint::Window) {}

#[cfg(windows)]
pub(crate) fn run_folder_picker_helper(title: Option<OsString>) -> anyhow::Result<()> {
    use std::io::Write;

    let title = title
        .as_deref()
        .and_then(|title| title.to_str())
        .unwrap_or("Select folder");
    if let Some(path) = rfd::FileDialog::new().set_title(title).pick_folder() {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(path.display().to_string().as_bytes())?;
        stdout.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(windows)]
fn pick_folder_in_helper(title: &str) -> anyhow::Result<Option<String>> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = Command::new(std::env::current_exe()?)
        .arg(PICK_FOLDER_HELPER_ARG)
        .arg(title)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;

    if !output.status.success() {
        anyhow::bail!("folder picker helper exited with status {}", output.status);
    }

    let selected = String::from_utf8(output.stdout)?;
    let selected = selected.trim_end_matches(&['\r', '\n'][..]).to_string();
    Ok((!selected.is_empty()).then_some(selected))
}

#[cfg(windows)]
pub(crate) fn browse_folder(ui: &AppWindow) -> Option<String> {
    match pick_folder_in_helper(&t(ui, "runtime.browse_title")) {
        Ok(path) => path,
        Err(e) => {
            log::warn!("文件夹选择 helper 失败: {e:#}");
            None
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn browse_folder(ui: &AppWindow) -> Option<String> {
    rfd::FileDialog::new()
        .set_title(t(ui, "runtime.browse_title"))
        .pick_folder()
        .map(|p| p.display().to_string())
}

pub(crate) fn open_config_directory(ui: &AppWindow) {
    let path = match app_paths::data_dir() {
        Ok(path) => path,
        Err(error) => {
            let message = tr(
                ui,
                "runtime.open_config_directory_failed",
                [format!("解析 ValStretch 配置目录失败: {error:#}")],
            );
            push_log(ui, &format_error_line(ui, &message));
            set_status(ui, &message, ToastKind::Error);
            return;
        }
    };

    let result = std::fs::create_dir_all(&path).and_then(|()| reveal_directory(&path));
    match result {
        Ok(()) => {
            let message = tr(
                ui,
                "runtime.open_config_directory_opened",
                [path.display().to_string()],
            );
            push_log(ui, &message);
            set_status(ui, &message, ToastKind::Success);
        }
        Err(error) => {
            let message = tr(
                ui,
                "runtime.open_config_directory_failed",
                [format!("{}: {error}", path.display())],
            );
            push_log(ui, &format_error_line(ui, &message));
            set_status(ui, &message, ToastKind::Error);
        }
    }
}

#[cfg(windows)]
fn reveal_directory(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new("explorer.exe")
        .arg(path)
        .spawn()
        .map(|_| ())
}

#[cfg(not(windows))]
fn reveal_directory(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
}
