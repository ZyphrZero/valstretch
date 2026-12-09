//! 系统托盘集成、显隐切换与退出清理。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

#[cfg(windows)]
use crate::tray_win::{TrayEvent, TrayItem, WinTray};
use crate::AppWindow;

use super::driver_panel::switch_driver_mode_async;
use super::window::{force_full_repaint, restore_main_window, set_window_icon};
use super::{lock_manual_monitor_slot, t, AutoMonitorSlot, ManualMonitorSlot};

#[cfg(windows)]
pub(crate) struct TrayState {
    pub(crate) tray: WinTray,
    _timer: slint::Timer,
    last_language: Cell<Option<i32>>,
    last_auto_mode_state: Cell<Option<(bool, bool)>>,
}

#[cfg(not(windows))]
pub(crate) struct TrayState;

pub(crate) fn request_close(
    ui: &AppWindow,
    monitor_slot: &AutoMonitorSlot,
    monitor_disable_slot: &ManualMonitorSlot,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    if ui.get_close_to_tray() {
        hide_to_tray(ui);
        return;
    }

    quit_application(monitor_slot, monitor_disable_slot, tray_state);
}

pub(crate) fn cleanup_runtime(
    monitor_slot: &AutoMonitorSlot,
    monitor_disable_slot: &ManualMonitorSlot,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    if let Some(mut mon) = monitor_slot.borrow_mut().take() {
        mon.stop();
    }
    if let Some(mut route) = lock_manual_monitor_slot(monitor_disable_slot).take() {
        if let Err(error) = route.restore() {
            log::error!("退出时恢复手动 Monitor 事务失败: {error:#}");
        }
    }
    let _ = tray_state.borrow_mut().take();
    super::startup::clear_pending_elevation_handler();
}

pub(crate) fn quit_application(
    monitor_slot: &AutoMonitorSlot,
    monitor_disable_slot: &ManualMonitorSlot,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    cleanup_runtime(monitor_slot, monitor_disable_slot, tray_state);
    let _ = slint::quit_event_loop();
}

pub(crate) fn hide_to_tray(ui: &AppWindow) {
    ui.set_panel_visible(false);
    let _ = ui.window().hide();
}

pub(crate) fn show_from_tray(ui: &AppWindow) {
    ui.set_panel_visible(true);
    ui.window().set_minimized(false);
    let _ = ui.show();
    ui.window().set_minimized(false);
    restore_main_window(ui.window());
    set_window_icon(ui.window());
    force_full_repaint(ui.window());
    let ui_weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(0), move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };

        let window = ui.window();
        force_full_repaint(window);
        let base = window.size();
        if base.width == 0 || base.height == 0 {
            window.request_redraw();
            return;
        }

        let bumped = slint::PhysicalSize::new(base.width, base.height.saturating_add(1));
        window.set_size(bumped);
        window.request_redraw();

        let ui_weak_restore = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(16), move || {
            let Some(ui) = ui_weak_restore.upgrade() else {
                return;
            };

            let window = ui.window();
            window.set_size(base);
            force_full_repaint(window);
            window.request_redraw();
        });
    });
}

#[cfg(windows)]
pub(crate) fn initialize_tray(
    ui: &AppWindow,
    tray_state: Rc<RefCell<Option<TrayState>>>,
    monitor_slot: AutoMonitorSlot,
    monitor_disable_slot: ManualMonitorSlot,
) -> anyhow::Result<()> {
    let tooltip = format!("ValStretch v{}", env!("CARGO_PKG_VERSION"));
    let (tray, rx) = WinTray::new(
        &tooltip,
        &t(ui, "tray.show"),
        &t(ui, "tray.auto_mode"),
        &t(ui, "tray.exit"),
    )?;
    let ui_weak = ui.as_weak();
    let monitor_slot_for_events = monitor_slot.clone();
    let monitor_disable_slot_for_events = monitor_disable_slot.clone();
    // 使用 Weak 避免 `tray_state -> TrayState._timer -> 闭包 -> tray_state` 强引用环。
    let tray_state_weak = Rc::downgrade(&tray_state);
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            let Some(tray_state_for_events) = tray_state_weak.upgrade() else {
                return;
            };
            if let Some(ui) = ui_weak.upgrade() {
                sync_tray_text(&ui, &tray_state_for_events);
            }
            while let Ok(event) = rx.try_recv() {
                match event {
                    TrayEvent::Toggle => {
                        if let Some(ui) = ui_weak.upgrade() {
                            if ui.get_panel_visible() && !ui.window().is_minimized() {
                                hide_to_tray(&ui);
                            } else {
                                show_from_tray(&ui);
                            }
                        }
                    }
                    TrayEvent::Show => {
                        if let Some(ui) = ui_weak.upgrade() {
                            show_from_tray(&ui);
                        }
                    }
                    TrayEvent::ToggleAutoMode => {
                        if let Some(ui) = ui_weak.upgrade() {
                            if tray_auto_mode_toggle_enabled(&ui) {
                                ui.invoke_auto_mode_toggled(!ui.get_auto_mode());
                            }
                        }
                    }
                    TrayEvent::Exit => {
                        let monitor_slot = monitor_slot_for_events.clone();
                        let monitor_disable_slot = monitor_disable_slot_for_events.clone();
                        let tray_state = tray_state_for_events.clone();
                        slint::Timer::single_shot(Duration::from_millis(0), move || {
                            quit_application(&monitor_slot, &monitor_disable_slot, &tray_state);
                        });
                    }
                    TrayEvent::Hotkey(mode_id) => {
                        if let Some(ui) = ui_weak.upgrade() {
                            switch_driver_mode_async(
                                &ui,
                                mode_id,
                                &monitor_disable_slot_for_events,
                            );
                        }
                    }
                }
            }
        },
    );

    *tray_state.borrow_mut() = Some(TrayState {
        tray,
        _timer: timer,
        last_language: Cell::new(None),
        last_auto_mode_state: Cell::new(None),
    });
    sync_tray_text(ui, &tray_state);
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn initialize_tray(
    _ui: &AppWindow,
    _tray_state: Rc<RefCell<Option<TrayState>>>,
    _monitor_slot: AutoMonitorSlot,
    _monitor_disable_slot: ManualMonitorSlot,
) -> anyhow::Result<()> {
    anyhow::bail!("托盘功能仅支持 Windows");
}

#[cfg(windows)]
pub(crate) fn sync_tray_text(ui: &AppWindow, tray_state: &Rc<RefCell<Option<TrayState>>>) {
    let mut tray_state = tray_state.borrow_mut();
    let Some(state) = tray_state.as_mut() else {
        return;
    };

    let language = ui.get_language();
    if state.last_language.get() != Some(language) {
        state.tray.set_label(TrayItem::Show, &t(ui, "tray.show"));
        state
            .tray
            .set_label(TrayItem::AutoMode, &t(ui, "tray.auto_mode"));
        state.tray.set_label(TrayItem::Exit, &t(ui, "tray.exit"));
        state.last_language.set(Some(language));
        // ModifyMenuW 替换菜单文案时可能重置勾选状态，强制下次同步勾选。
        state.last_auto_mode_state.set(None);
    }

    let auto_mode_state = (tray_auto_mode_toggle_enabled(ui), ui.get_auto_mode());
    if state.last_auto_mode_state.get() != Some(auto_mode_state) {
        state
            .tray
            .set_auto_mode_state(auto_mode_state.0, auto_mode_state.1);
        state.last_auto_mode_state.set(Some(auto_mode_state));
    }
}

#[cfg(not(windows))]
pub(crate) fn sync_tray_text(_ui: &AppWindow, _tray_state: &Rc<RefCell<Option<TrayState>>>) {}

pub(crate) fn tray_auto_mode_toggle_enabled(ui: &AppWindow) -> bool {
    ui.get_mode() == 0
        && (ui.get_auto_mode() || (!ui.get_driver_mode_busy() && !ui.get_auto_configuring()))
}
