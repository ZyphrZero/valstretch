//! 手动模式驱动分辨率全局快捷键：按键捕获、校验、持久化与 Win32 注册同步。

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use vs::driver_mode_hotkeys::{
    DriverModeHotkeyBinding, DriverModeHotkeys, HotkeyKey, HotkeyModifiers,
};

#[cfg(windows)]
use crate::tray_win;
use crate::{AppWindow, ToastKind};

use super::driver_panel::{driver_mode_row_label, report_driver_mode_error};
use super::tray::TrayState;
use super::{format_error_line, push_log, set_status, tr};

pub(crate) struct DriverHotkeyRuntime {
    pub(crate) store: DriverModeHotkeys,
    pub(crate) catalog_mode_ids: Vec<String>,
    pub(crate) captured: Option<DriverModeHotkeyBinding>,
}

pub(crate) fn bind_callbacks(
    ui: &AppWindow,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    {
        let ui_weak = ui.as_weak();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_edit_driver_hotkey(move |mode_id| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if ui.get_auto_mode() {
                return;
            }
            let Some(target_label) = driver_mode_row_label(&ui, mode_id.as_str()) else {
                return;
            };
            if let Err(error) =
                replace_registered_driver_hotkeys(&ui, &driver_hotkey_state, &tray_state, false)
            {
                report_driver_mode_error(&ui, "runtime.driver_hotkey_register_failed", &error);
                return;
            }
            let existing = driver_hotkey_state
                .borrow()
                .store
                .binding_for(mode_id.as_str())
                .cloned();
            driver_hotkey_state.borrow_mut().captured = existing.clone();
            ui.set_driver_hotkey_mode_id(mode_id);
            ui.set_driver_hotkey_target_label(target_label.into());
            ui.set_driver_hotkey_capture_text(
                existing
                    .as_ref()
                    .map(DriverModeHotkeyBinding::label)
                    .unwrap_or_default()
                    .into(),
            );
            ui.set_driver_hotkey_capture_valid(existing.is_some());
            ui.set_driver_hotkey_error("".into());
            ui.set_driver_hotkey_unmodified_warning(
                existing
                    .as_ref()
                    .is_some_and(|binding| binding.modifiers.is_empty()),
            );
            ui.set_driver_hotkey_has_binding(existing.is_some());
            ui.set_driver_hotkey_dialog_visible(true);
        });
    }
    {
        let ui_weak = ui.as_weak();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_save_driver_hotkey(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let Some(binding) = driver_hotkey_state.borrow().captured.clone() else {
                return;
            };
            let target_label = ui.get_driver_hotkey_target_label().to_string();
            let hotkey_label = binding.label();
            let mut candidate = driver_hotkey_state.borrow().store.clone();
            if let Err(error) = candidate.set_binding(binding) {
                ui.set_driver_hotkey_error(error.to_string().into());
                return;
            }
            match commit_driver_hotkeys(&ui, &driver_hotkey_state, &tray_state, candidate) {
                Ok(()) => {
                    ui.set_driver_hotkey_dialog_visible(false);
                    let message = tr(
                        &ui,
                        "runtime.driver_mode_hotkey_saved",
                        [target_label, hotkey_label],
                    );
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => {
                    let _ = replace_registered_driver_hotkeys(
                        &ui,
                        &driver_hotkey_state,
                        &tray_state,
                        manual_driver_hotkeys_enabled(&ui),
                    );
                    let message_key = driver_hotkey_commit_error_message_key(&error);
                    let message_arg = if message_key == "home.hotkey_registration_failed" {
                        hotkey_label
                    } else {
                        format!("{error:#}")
                    };
                    let message = tr(&ui, message_key, [message_arg]);
                    ui.set_driver_hotkey_error(message.into());
                    push_log(&ui, &format_error_line(&ui, &format!("{error:#}")));
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_clear_driver_hotkey(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let mode_id = ui.get_driver_hotkey_mode_id().to_string();
            let target_label = ui.get_driver_hotkey_target_label().to_string();
            let mut candidate = driver_hotkey_state.borrow().store.clone();
            if candidate.remove_binding(&mode_id).is_none() {
                cancel_driver_hotkey_edit(&ui, &driver_hotkey_state, &tray_state);
                return;
            }
            match commit_driver_hotkeys(&ui, &driver_hotkey_state, &tray_state, candidate) {
                Ok(()) => {
                    ui.set_driver_hotkey_dialog_visible(false);
                    let message = tr(&ui, "runtime.driver_mode_hotkey_cleared", [target_label]);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => {
                    let _ = replace_registered_driver_hotkeys(
                        &ui,
                        &driver_hotkey_state,
                        &tray_state,
                        manual_driver_hotkeys_enabled(&ui),
                    );
                    ui.set_driver_hotkey_error(error.to_string().into());
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_cancel_driver_hotkey(move || {
            if let Some(ui) = ui_weak.upgrade() {
                cancel_driver_hotkey_edit(&ui, &driver_hotkey_state, &tray_state);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_sync_driver_hotkeys(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let mode_ids = ui
                .get_driver_mode_rows()
                .iter()
                .map(|row| row.id.to_string())
                .collect();
            driver_hotkey_state.borrow_mut().catalog_mode_ids = mode_ids;
            refresh_driver_hotkey_rows(&ui, &driver_hotkey_state.borrow());
            let enabled =
                manual_driver_hotkeys_enabled(&ui) && !ui.get_driver_hotkey_dialog_visible();
            if let Err(error) =
                replace_registered_driver_hotkeys(&ui, &driver_hotkey_state, &tray_state, enabled)
            {
                report_driver_mode_error(&ui, "runtime.driver_hotkey_register_failed", &error);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_remove_deleted_driver_hotkey(move |mode_id| {
            let Some(ui) = ui_weak.upgrade() else {
                return false;
            };
            match remove_driver_mode_hotkey(
                &ui,
                mode_id.as_str(),
                &driver_hotkey_state,
                &tray_state,
            ) {
                Ok(()) => true,
                Err(error) => {
                    report_driver_mode_error(&ui, "runtime.driver_hotkey_remove_failed", &error);
                    false
                }
            }
        });
    }
}

#[cfg(windows)]
pub(crate) fn hotkey_modifiers_from_winit(
    state: winit::keyboard::ModifiersState,
) -> HotkeyModifiers {
    let mut modifiers = HotkeyModifiers::NONE;
    if state.control_key() {
        modifiers |= HotkeyModifiers::CTRL;
    }
    if state.alt_key() {
        modifiers |= HotkeyModifiers::ALT;
    }
    if state.shift_key() {
        modifiers |= HotkeyModifiers::SHIFT;
    }
    if state.super_key() {
        modifiers |= HotkeyModifiers::WIN;
    }
    modifiers
}

#[cfg(windows)]
pub(crate) fn hotkey_key_from_winit(event: &winit::event::KeyEvent) -> Option<HotkeyKey> {
    use winit::keyboard::{Key, PhysicalKey};
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

    let logical_key = event.key_without_modifiers();
    let logical_character = match &logical_key {
        Key::Character(value) => Some(value.as_ref()),
        _ => None,
    };
    let physical_code = match event.physical_key {
        PhysicalKey::Code(code) => Some(code),
        PhysicalKey::Unidentified(_) => None,
    };
    hotkey_key_from_parts(logical_character, physical_code)
}

#[cfg(windows)]
pub(crate) fn hotkey_key_from_parts(
    logical_character: Option<&str>,
    physical_code: Option<winit::keyboard::KeyCode>,
) -> Option<HotkeyKey> {
    use winit::keyboard::KeyCode;

    if let Some(value) = logical_character {
        let normalized = value.to_ascii_uppercase();
        if normalized.len() == 1 && normalized.as_bytes()[0].is_ascii_uppercase() {
            if let Ok(key) = normalized.parse() {
                return Some(key);
            }
        }
    }

    Some(match physical_code? {
        KeyCode::Digit0 => HotkeyKey::Digit0,
        KeyCode::Digit1 => HotkeyKey::Digit1,
        KeyCode::Digit2 => HotkeyKey::Digit2,
        KeyCode::Digit3 => HotkeyKey::Digit3,
        KeyCode::Digit4 => HotkeyKey::Digit4,
        KeyCode::Digit5 => HotkeyKey::Digit5,
        KeyCode::Digit6 => HotkeyKey::Digit6,
        KeyCode::Digit7 => HotkeyKey::Digit7,
        KeyCode::Digit8 => HotkeyKey::Digit8,
        KeyCode::Digit9 => HotkeyKey::Digit9,
        KeyCode::F1 => HotkeyKey::F1,
        KeyCode::F2 => HotkeyKey::F2,
        KeyCode::F3 => HotkeyKey::F3,
        KeyCode::F4 => HotkeyKey::F4,
        KeyCode::F5 => HotkeyKey::F5,
        KeyCode::F6 => HotkeyKey::F6,
        KeyCode::F7 => HotkeyKey::F7,
        KeyCode::F8 => HotkeyKey::F8,
        KeyCode::F9 => HotkeyKey::F9,
        KeyCode::F10 => HotkeyKey::F10,
        KeyCode::F11 => HotkeyKey::F11,
        KeyCode::F12 => HotkeyKey::F12,
        KeyCode::F13 => HotkeyKey::F13,
        KeyCode::F14 => HotkeyKey::F14,
        KeyCode::F15 => HotkeyKey::F15,
        KeyCode::F16 => HotkeyKey::F16,
        KeyCode::F17 => HotkeyKey::F17,
        KeyCode::F18 => HotkeyKey::F18,
        KeyCode::F19 => HotkeyKey::F19,
        KeyCode::F20 => HotkeyKey::F20,
        KeyCode::F21 => HotkeyKey::F21,
        KeyCode::F22 => HotkeyKey::F22,
        KeyCode::F23 => HotkeyKey::F23,
        KeyCode::F24 => HotkeyKey::F24,
        KeyCode::Semicolon => HotkeyKey::Semicolon,
        KeyCode::Equal => HotkeyKey::Equal,
        KeyCode::Comma => HotkeyKey::Comma,
        KeyCode::Minus => HotkeyKey::Minus,
        KeyCode::Period => HotkeyKey::Period,
        KeyCode::Slash => HotkeyKey::Slash,
        KeyCode::Backquote => HotkeyKey::Backquote,
        KeyCode::BracketLeft => HotkeyKey::BracketLeft,
        KeyCode::Backslash => HotkeyKey::Backslash,
        KeyCode::BracketRight => HotkeyKey::BracketRight,
        KeyCode::Quote => HotkeyKey::Quote,
        _ => return None,
    })
}

#[cfg(windows)]
pub(crate) fn driver_hotkey_commit_error_message_key(error: &anyhow::Error) -> &'static str {
    if error
        .downcast_ref::<tray_win::HotkeyUpdateError>()
        .is_some()
    {
        "home.hotkey_registration_failed"
    } else {
        "home.hotkey_persistence_failed"
    }
}

#[cfg(not(windows))]
pub(crate) fn driver_hotkey_commit_error_message_key(_error: &anyhow::Error) -> &'static str {
    "home.hotkey_persistence_failed"
}

fn refresh_driver_hotkey_rows(ui: &AppWindow, driver_hotkey_state: &DriverHotkeyRuntime) {
    let mut rows = ui.get_driver_mode_rows().iter().collect::<Vec<_>>();
    for row in &mut rows {
        let hotkey = driver_hotkey_state.store.binding_for(row.id.as_str());
        row.hotkey_label = hotkey
            .map(|binding| binding.label())
            .unwrap_or_default()
            .into();
        row.hotkey_bound = hotkey.is_some();
    }
    ui.set_driver_mode_rows(ModelRc::new(VecModel::from(rows)));
}

pub(crate) fn manual_driver_hotkeys_enabled(ui: &AppWindow) -> bool {
    ui.get_mode() == 1 && !ui.get_auto_mode()
}

pub(crate) fn replace_registered_driver_hotkeys(
    ui: &AppWindow,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
    enabled: bool,
) -> anyhow::Result<()> {
    let state = driver_hotkey_state.borrow();
    replace_registered_driver_hotkeys_for_store(
        ui,
        &state.store,
        &state.catalog_mode_ids,
        tray_state,
        enabled,
    )
}

fn replace_registered_driver_hotkeys_for_store(
    _ui: &AppWindow,
    store: &DriverModeHotkeys,
    catalog_mode_ids: &[String],
    tray_state: &Rc<RefCell<Option<TrayState>>>,
    enabled: bool,
) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use tray_win::TrayHotkeyBinding;

        let bindings = if enabled {
            store.bindings_for_catalog(catalog_mode_ids)
        } else {
            Vec::new()
        };
        let registrations = bindings
            .into_iter()
            .map(|binding| {
                let modifiers = binding.win32_modifiers();
                let virtual_key = binding.win32_vk();
                TrayHotkeyBinding {
                    mode_id: binding.mode_id,
                    modifiers,
                    virtual_key,
                }
            })
            .collect::<Vec<_>>();
        if let Some(state) = tray_state.borrow().as_ref() {
            if registrations.is_empty() {
                state.tray.clear_hotkeys()?;
            } else {
                state.tray.replace_hotkeys(&registrations)?;
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (store, catalog_mode_ids, tray_state, enabled);
    }
    Ok(())
}

fn commit_driver_hotkeys(
    ui: &AppWindow,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
    candidate: DriverModeHotkeys,
) -> anyhow::Result<()> {
    candidate.validate()?;
    let (previous, catalog_mode_ids) = {
        let state = driver_hotkey_state.borrow();
        (state.store.clone(), state.catalog_mode_ids.clone())
    };
    let enabled = manual_driver_hotkeys_enabled(ui);
    replace_registered_driver_hotkeys_for_store(
        ui,
        &candidate,
        &catalog_mode_ids,
        tray_state,
        enabled,
    )?;
    if let Err(error) = candidate.save() {
        let rollback = replace_registered_driver_hotkeys_for_store(
            ui,
            &previous,
            &catalog_mode_ids,
            tray_state,
            enabled,
        );
        if let Err(rollback_error) = rollback {
            return Err(error.context(format!(
                "保存快捷键失败，恢复旧全局快捷键集合也失败: {rollback_error:#}"
            )));
        }
        return Err(error);
    }
    let mut state = driver_hotkey_state.borrow_mut();
    state.store = candidate;
    state.captured = None;
    refresh_driver_hotkey_rows(ui, &state);
    Ok(())
}

fn remove_driver_mode_hotkey(
    ui: &AppWindow,
    mode_id: &str,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) -> anyhow::Result<()> {
    let mut candidate = driver_hotkey_state.borrow().store.clone();
    if candidate.remove_binding(mode_id).is_none() {
        return Ok(());
    }
    commit_driver_hotkeys(ui, driver_hotkey_state, tray_state, candidate)
}

pub(crate) fn capture_driver_hotkey(
    ui: &AppWindow,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    modifiers: HotkeyModifiers,
    key: HotkeyKey,
) {
    let mode_id = ui.get_driver_hotkey_mode_id().to_string();
    let binding = DriverModeHotkeyBinding {
        mode_id: mode_id.clone(),
        modifiers,
        key,
    };
    let label = binding.label();
    let conflict = driver_hotkey_state
        .borrow()
        .store
        .binding_for_hotkey(modifiers, key)
        .filter(|existing| existing.mode_id != mode_id)
        .cloned();
    ui.set_driver_hotkey_capture_text(label.clone().into());
    ui.set_driver_hotkey_unmodified_warning(modifiers.is_empty());
    if let Some(conflict) = conflict {
        let target = driver_mode_row_label(ui, &conflict.mode_id).unwrap_or(conflict.mode_id);
        ui.set_driver_hotkey_error(tr(ui, "home.hotkey_conflict", [label, target]).into());
        ui.set_driver_hotkey_capture_valid(false);
        driver_hotkey_state.borrow_mut().captured = None;
    } else {
        ui.set_driver_hotkey_error("".into());
        ui.set_driver_hotkey_capture_valid(true);
        driver_hotkey_state.borrow_mut().captured = Some(binding);
    }
}

pub(crate) fn cancel_driver_hotkey_edit(
    ui: &AppWindow,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    ui.set_driver_hotkey_dialog_visible(false);
    driver_hotkey_state.borrow_mut().captured = None;
    if let Err(error) = replace_registered_driver_hotkeys(
        ui,
        driver_hotkey_state,
        tray_state,
        manual_driver_hotkeys_enabled(ui),
    ) {
        report_driver_mode_error(ui, "runtime.driver_hotkey_register_failed", &error);
    }
}
