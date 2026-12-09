//! 驱动自定义分辨率目录与 Monitor 设备面板的 UI 绑定与后台刷新。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use vs::display;
use vs::driver_modes::{self, CustomModeRequest, DriverModeCatalog};
use vs::elevation;
use vs::i18n::{self, Language};
use vs::manual_display_state;
use vs::monitor_device;
use vs::monitor_disable_auto;
use vs::monitor_disable_route;

use crate::{AppWindow, DriverModeRow, MonitorPanelRow, ToastKind};

use super::hotkeys::manual_driver_hotkeys_enabled;
use super::settings_panel::save_settings;
use super::startup::{
    report_elevation_declined, request_monitor_elevation_async, MonitorElevationDecision,
    RuntimeElevationCheck,
};
use super::tray::{quit_application, TrayState};
use super::{
    format_error_line, lock_manual_monitor_slot, push_log, set_status, t, tr, ui_language,
    AutoMonitorSlot, ManualMonitorSlot,
};

static MONITOR_STATUS_REFRESHING: AtomicBool = AtomicBool::new(false);

pub(crate) fn bind_callbacks(
    ui: &AppWindow,
    monitor_slot: &AutoMonitorSlot,
    monitor_disable_slot: &ManualMonitorSlot,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let tray_state = tray_state.clone();
        ui.on_disable_monitors(move || {
            let ui = ui_weak.unwrap();
            if ui.get_auto_mode() || ui.get_driver_mode_busy() {
                return;
            }
            if lock_manual_monitor_slot(&monitor_disable_slot).is_some() {
                let message = tr(
                    &ui,
                    "runtime.monitors_disable_failed",
                    [t(&ui, "runtime.monitor_route_already_active")],
                );
                push_log(&ui, &message);
                set_status(&ui, &message, ToastKind::Error);
                return;
            }

            let monitor_slot_for_elevation = monitor_slot.clone();
            let monitor_disable_slot_for_elevation = monitor_disable_slot.clone();
            let tray_state_for_elevation = tray_state.clone();
            match request_monitor_elevation_async(
                &ui,
                elevation::ElevationPurpose::ManualMonitor,
                move |ui, decision| match decision {
                    Ok(MonitorElevationDecision::Ready) => {}
                    Ok(MonitorElevationDecision::Declined) => report_elevation_declined(ui),
                    Ok(MonitorElevationDecision::Relaunched) => quit_application(
                        &monitor_slot_for_elevation,
                        &monitor_disable_slot_for_elevation,
                        &tray_state_for_elevation,
                    ),
                    Err(error) => report_disable_monitors_elevation_error(ui, &error),
                },
            ) {
                Ok(RuntimeElevationCheck::Ready) => {}
                Ok(RuntimeElevationCheck::Prompting) => return,
                Err(error) => {
                    report_disable_monitors_elevation_error(&ui, &error);
                    return;
                }
            }

            ui.set_driver_mode_busy(true);
            let weak = ui.as_weak();
            let monitor_disable_slot = monitor_disable_slot.clone();
            std::thread::spawn(move || {
                let result = monitor_disable_route::disable_all_monitors();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    match result {
                        Ok(active) => {
                            *lock_manual_monitor_slot(&monitor_disable_slot) = Some(active);
                            ui.set_monitor_route_active(true);
                            let message = t(&ui, "runtime.monitors_disabled");
                            push_log(&ui, &message);
                            set_status(&ui, &message, ToastKind::Success);
                        }
                        Err(error) => {
                            let message = tr(
                                &ui,
                                "runtime.monitors_disable_failed",
                                [format!("{error:#}")],
                            );
                            push_log(&ui, &format_error_line(&ui, &message));
                            set_status(&ui, &message, ToastKind::Error);
                        }
                    }
                    ui.set_driver_mode_busy(false);
                });
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        let monitor_disable_slot = monitor_disable_slot.clone();
        ui.on_enable_monitors(move || {
            let ui = ui_weak.unwrap();
            if ui.get_auto_mode() || ui.get_driver_mode_busy() {
                return;
            }
            let Some(mut active) = lock_manual_monitor_slot(&monitor_disable_slot).take() else {
                let message = tr(
                    &ui,
                    "runtime.monitors_enable_failed",
                    [t(&ui, "runtime.monitor_route_not_active")],
                );
                push_log(&ui, &message);
                set_status(&ui, &message, ToastKind::Error);
                return;
            };
            ui.set_driver_mode_busy(true);
            let weak = ui.as_weak();
            let monitor_disable_slot = monitor_disable_slot.clone();
            std::thread::spawn(move || {
                let result = active.restore();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    match result {
                        Ok(()) => {
                            ui.set_monitor_route_active(false);
                            let message = t(&ui, "runtime.monitors_enabled");
                            push_log(&ui, &message);
                            set_status(&ui, &message, ToastKind::Success);
                        }
                        Err(error) => {
                            let message = tr(
                                &ui,
                                "runtime.monitors_enable_failed",
                                [format!("{error:#}")],
                            );
                            push_log(&ui, &format_error_line(&ui, &message));
                            set_status(&ui, &message, ToastKind::Error);
                            *lock_manual_monitor_slot(&monitor_disable_slot) = Some(active);
                        }
                    }
                    ui.set_driver_mode_busy(false);
                });
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_refresh_monitor_panel(move || {
            if let Some(ui) = ui_weak.upgrade() {
                refresh_monitor_panel_async(&ui);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let monitor_slot = monitor_slot.clone();
        let tray_state = tray_state.clone();
        ui.on_set_monitor_enabled(move |instance_id, enabled| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if ui.get_driver_mode_busy() || ui.get_monitor_panel_busy() {
                return;
            }
            let automatic_active = ui.get_auto_mode();
            if automatic_active
                && !matches!(
                    ui.get_monitor_auto_phase_key().as_str(),
                    "monitor_auto.phase_active" | "monitor_auto.phase_changed"
                )
            {
                return;
            }
            if MONITOR_STATUS_REFRESHING
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }

            if !automatic_active && lock_manual_monitor_slot(&monitor_disable_slot).is_none() {
                let instance_id_for_elevation = instance_id.to_string();
                let monitor_slot_for_elevation = monitor_slot.clone();
                let monitor_disable_slot_for_elevation = monitor_disable_slot.clone();
                let tray_state_for_elevation = tray_state.clone();
                match request_monitor_elevation_async(
                    &ui,
                    elevation::ElevationPurpose::ManualMonitor,
                    move |ui, decision| match decision {
                        Ok(MonitorElevationDecision::Ready) => {}
                        Ok(MonitorElevationDecision::Declined) => {
                            report_elevation_declined(ui);
                            refresh_monitor_panel_async(ui);
                        }
                        Ok(MonitorElevationDecision::Relaunched) => quit_application(
                            &monitor_slot_for_elevation,
                            &monitor_disable_slot_for_elevation,
                            &tray_state_for_elevation,
                        ),
                        Err(error) => {
                            report_monitor_state_elevation_error(
                                ui,
                                &instance_id_for_elevation,
                                &error,
                            );
                            refresh_monitor_panel_async(ui);
                        }
                    },
                ) {
                    Ok(RuntimeElevationCheck::Ready) => {}
                    Ok(RuntimeElevationCheck::Prompting) => {
                        MONITOR_STATUS_REFRESHING.store(false, Ordering::SeqCst);
                        refresh_monitor_panel_async(&ui);
                        return;
                    }
                    Err(error) => {
                        MONITOR_STATUS_REFRESHING.store(false, Ordering::SeqCst);
                        report_monitor_state_elevation_error(&ui, instance_id.as_str(), &error);
                        refresh_monitor_panel_async(&ui);
                        return;
                    }
                }
            }

            let instance_id = instance_id.to_string();
            let active = if automatic_active {
                None
            } else {
                lock_manual_monitor_slot(&monitor_disable_slot).take()
            };
            ui.set_monitor_panel_busy(true);
            ui.set_driver_mode_busy(true);
            let weak = ui.as_weak();
            let monitor_disable_slot_for_worker = monitor_disable_slot.clone();
            std::thread::spawn(move || {
                let (active, operation_result, state_result) = if automatic_active {
                    match monitor_disable_auto::set_monitor_enabled_during_auto(
                        &instance_id,
                        enabled,
                    ) {
                        Ok(states) => (None, Ok(()), Ok(states)),
                        Err(error) => (
                            None,
                            Err(error),
                            monitor_device::enumerate_present_monitors(),
                        ),
                    }
                } else if let Some(mut active) = active {
                    let result = active.set_monitor_enabled(&instance_id, enabled);
                    let states = monitor_device::enumerate_present_monitors();
                    (Some(active), result, states)
                } else {
                    let result = monitor_disable_route::set_monitor_enabled(&instance_id, enabled);
                    match result {
                        Ok(active) => (
                            Some(active),
                            Ok(()),
                            monitor_device::enumerate_present_monitors(),
                        ),
                        Err(error) => (
                            None,
                            Err(error),
                            monitor_device::enumerate_present_monitors(),
                        ),
                    }
                };
                let state_refresh_error = state_result
                    .as_ref()
                    .err()
                    .map(|error| format!("{error:#}"));
                let state_verified = state_refresh_error.is_none();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if !automatic_active {
                        *lock_manual_monitor_slot(&monitor_disable_slot_for_worker) = active;
                        ui.set_monitor_route_active(
                            lock_manual_monitor_slot(&monitor_disable_slot_for_worker).is_some(),
                        );
                    }
                    apply_monitor_panel_result(&ui, state_result);
                    match operation_result {
                        Ok(()) if state_verified => {
                            let state = if enabled {
                                t(&ui, "monitor_auto.device_enabled")
                            } else {
                                t(&ui, "monitor_auto.device_disabled")
                            };
                            let message =
                                tr(&ui, "runtime.monitor_state_changed", [instance_id, state]);
                            push_log(&ui, &message);
                            set_status(&ui, &message, ToastKind::Success);
                        }
                        Ok(()) => {
                            let message = ui.get_monitor_panel_error().to_string();
                            push_log(&ui, &format_error_line(&ui, &message));
                            set_status(&ui, &message, ToastKind::Error);
                        }
                        Err(error) => {
                            let detail = state_refresh_error.map_or_else(
                                || format!("{error:#}"),
                                |refresh_error| {
                                    format!("{error:#}\n操作后的状态复查也失败: {refresh_error}")
                                },
                            );
                            let message = tr(
                                &ui,
                                "runtime.monitor_state_change_failed",
                                [instance_id, detail],
                            );
                            ui.set_monitor_panel_error(message.clone().into());
                            push_log(&ui, &format_error_line(&ui, &message));
                            set_status(&ui, &message, ToastKind::Error);
                        }
                    }
                    ui.set_monitor_panel_busy(false);
                    ui.set_driver_mode_busy(false);
                });
                MONITOR_STATUS_REFRESHING.store(false, Ordering::SeqCst);
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_set_monitor_auto_target(move |mode_id| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if ui.get_auto_mode() || ui.get_driver_mode_busy() {
                return;
            }
            let mode_id = mode_id.to_string();
            let Some(row) = ui
                .get_driver_mode_rows()
                .iter()
                .find(|row| row.id.as_str() == mode_id)
            else {
                return;
            };
            if !row.auto_target_eligible {
                return;
            }
            let label = row.label.to_string();
            ui.set_monitor_auto_target_mode_id(mode_id.into());
            refresh_driver_mode_target_rows(&ui);
            let message = tr(&ui, "runtime.monitor_auto_target_selected", [label]);
            push_log(&ui, &message);
            set_status(&ui, &message, ToastKind::Success);
            save_settings(&ui);
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_refresh_driver_modes(move || {
            if let Some(ui) = ui_weak.upgrade() {
                refresh_driver_modes_async(&ui, true);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_reorder_driver_mode(move |from, to| {
            if from < 0 || to < 0 || from == to {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if ui.get_driver_mode_busy() || ui.get_auto_mode() {
                return;
            }
            let mut rows = ui.get_driver_mode_rows().iter().collect::<Vec<_>>();
            let from = from as usize;
            let to = to as usize;
            if from >= rows.len() || to >= rows.len() {
                return;
            }
            let row = rows.remove(from);
            rows.insert(to, row);
            for (index, row) in rows.iter_mut().enumerate() {
                row.order_index = index as i32;
            }
            let mode_ids = rows
                .iter()
                .map(|row| row.id.to_string())
                .collect::<Vec<_>>();
            if let Err(error) = driver_modes::save_primary_mode_order(&mode_ids) {
                report_driver_mode_error(&ui, "runtime.driver_mode_reorder_failed", &error);
                return;
            }
            ui.set_driver_mode_rows(ModelRc::new(VecModel::from(rows)));
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_create_driver_modes(
            move |preset_1440,
                  preset_1280_960,
                  preset_1920_1440,
                  custom_selected,
                  custom_width,
                  custom_height,
                  custom_refresh| {
                let ui = ui_weak.unwrap();
                if ui.get_driver_mode_busy() || ui.get_auto_mode() {
                    return;
                }
                let mut requests = Vec::with_capacity(4);
                if preset_1440 {
                    requests.push(CustomModeRequest::new(1440, 1080));
                }
                if preset_1280_960 {
                    requests.push(CustomModeRequest::new(1280, 960));
                }
                if preset_1920_1440 {
                    requests.push(CustomModeRequest::new(1920, 1440));
                }
                if custom_selected {
                    requests.push(CustomModeRequest::with_refresh_rate(
                        custom_width as u32,
                        custom_height as u32,
                        custom_refresh as u32,
                    ));
                }
                ui.set_driver_mode_busy(true);
                let weak = ui.as_weak();
                std::thread::spawn(move || {
                    let result = driver_modes::create_primary_modes(&requests);
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_driver_mode_busy(false);
                        match result {
                            Ok(result) => {
                                ui.set_preset_1440_selected(false);
                                ui.set_preset_1280_960_selected(false);
                                ui.set_preset_1920_1440_selected(false);
                                ui.set_custom_mode_selected(false);
                                apply_driver_catalog(&ui, &result.catalog);
                                let message =
                                    create_driver_modes_message(ui_language(&ui), &result.modes);
                                let toast_kind = if result.modes.iter().any(|item| {
                                    item.outcome
                                        == driver_modes::CreateModeOutcome::CreatedWindowsUnpublished
                                }) || result.modes.iter().all(|item| {
                                    item.outcome
                                        == driver_modes::CreateModeOutcome::AlreadyRegistered
                                }) {
                                    ToastKind::Info
                                } else {
                                    ToastKind::Success
                                };
                                push_log(&ui, &message);
                                set_status(&ui, &message, toast_kind);
                            }
                            Err(error) => {
                                report_driver_mode_create_error(&ui, &error);
                            }
                        }
                    });
                });
            },
        );
    }
    {
        let ui_weak = ui.as_weak();
        let monitor_disable_slot = monitor_disable_slot.clone();
        ui.on_switch_driver_mode(move |mode_id| {
            if let Some(ui) = ui_weak.upgrade() {
                switch_driver_mode_async(&ui, mode_id.to_string(), &monitor_disable_slot);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_delete_driver_mode(move |mode_id, confirm_external| {
            let ui = ui_weak.unwrap();
            if ui.get_driver_mode_busy() || ui.get_auto_mode() {
                return;
            }
            ui.set_driver_mode_busy(true);
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let result = driver_modes::delete_primary_mode(mode_id.as_str(), confirm_external);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_driver_mode_busy(false);
                    match result {
                        Ok(result) => {
                            apply_driver_catalog(&ui, &result.catalog);
                            let hotkey_cleanup_ok = ui.invoke_remove_deleted_driver_hotkey(mode_id);
                            let message = delete_driver_mode_message(
                                ui_language(&ui),
                                &result.mode,
                                result.outcome,
                            );
                            push_log(&ui, &message);
                            if hotkey_cleanup_ok {
                                set_status(&ui, &message, ToastKind::Success);
                            }
                        }
                        Err(error) => report_driver_mode_error(
                            &ui,
                            "runtime.driver_mode_remove_failed",
                            &error,
                        ),
                    }
                });
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_restore_original_display_mode(move || {
            let ui = ui_weak.unwrap();
            if ui.get_driver_mode_busy() || ui.get_auto_mode() {
                return;
            }
            ui.set_driver_mode_busy(true);
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let result = (|| -> anyhow::Result<_> {
                    let original = manual_display_state::restore_saved_original()?;
                    let catalog = driver_modes::enumerate_primary_modes()?;
                    Ok((original, catalog))
                })();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_driver_mode_busy(false);
                    match result {
                        Ok((original, catalog)) => {
                            apply_driver_catalog(&ui, &catalog);
                            ui.set_original_mode_available(false);
                            let message = tr(
                                &ui,
                                "runtime.original_display_restored",
                                [original.width.to_string(), original.height.to_string()],
                            );
                            push_log(&ui, &message);
                            set_status(&ui, &message, ToastKind::Success);
                        }
                        Err(error) => report_driver_mode_error(
                            &ui,
                            "runtime.original_display_restore_failed",
                            &error,
                        ),
                    }
                });
            });
        });
    }
}

pub(crate) fn start_monitor_panel_polling(ui: &AppWindow) -> slint::Timer {
    let timer = slint::Timer::default();
    let ui_weak = ui.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(1200),
        move || {
            if let Some(ui) = ui_weak.upgrade() {
                refresh_monitor_panel_async(&ui);
            }
        },
    );
    refresh_monitor_panel_async(ui);
    timer
}

pub(crate) fn switch_driver_mode_async(
    ui: &AppWindow,
    mode_id: String,
    monitor_disable_slot: &ManualMonitorSlot,
) {
    if !manual_driver_hotkeys_enabled(ui)
        || ui.get_driver_mode_busy()
        || ui.get_driver_hotkey_dialog_visible()
    {
        return;
    }
    ui.set_driver_mode_busy(true);
    let active_manual_monitor_transaction_id = lock_manual_monitor_slot(monitor_disable_slot)
        .as_ref()
        .map(|active| active.journal().transaction_id.clone());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = (|| -> anyhow::Result<_> {
            let actual = manual_display_state::switch_primary_mode(
                &mode_id,
                active_manual_monitor_transaction_id.as_deref(),
            )?;
            let catalog = driver_modes::enumerate_primary_modes()?;
            let original = manual_display_state::load_saved_original()?;
            Ok((actual, catalog, original))
        })();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_driver_mode_busy(false);
            match result {
                Ok((actual, catalog, original)) => {
                    apply_driver_catalog(&ui, &catalog);
                    ui.set_original_mode_available(original.is_some());
                    let message = tr(
                        &ui,
                        "runtime.driver_mode_switched",
                        [actual.width.to_string(), actual.height.to_string()],
                    );
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => {
                    report_driver_mode_error(&ui, "runtime.driver_mode_switch_failed", &error)
                }
            }
        });
    });
}

pub(crate) fn apply_driver_catalog(ui: &AppWindow, catalog: &DriverModeCatalog) {
    ui.set_driver_target_error(false);
    let refresh = catalog.target.refresh_rate.as_hz().unwrap_or(0.0);
    ui.set_driver_target_text(
        format!(
            "{} · {} · {}x{} @ {:.0} Hz",
            catalog.target.vendor.display_name(),
            catalog.target.monitor_name,
            catalog.target.current_width,
            catalog.target.current_height,
            refresh
        )
        .into(),
    );
    let target_mode_id = ui.get_monitor_auto_target_mode_id().to_string();
    let current_refresh = catalog
        .target
        .refresh_rate
        .as_hz()
        .map(|refresh| refresh.round() as u32);
    let guide_ready = catalog.modes.iter().any(|mode| {
        let mode_refresh = if mode.refresh_denominator == 0 {
            None
        } else {
            Some(
                ((u64::from(mode.refresh_numerator) + u64::from(mode.refresh_denominator) / 2)
                    / u64::from(mode.refresh_denominator)) as u32,
            )
        };
        mode.width == driver_modes::MONITOR_AUTO_GUIDE_WIDTH
            && mode.height == driver_modes::MONITOR_AUTO_GUIDE_HEIGHT
            && mode_refresh == current_refresh
    });
    ui.set_monitor_auto_guide_ready(guide_ready);
    let key = if guide_ready {
        "monitor_auto.guide_ready"
    } else {
        "monitor_auto.guide_missing"
    };
    ui.set_monitor_auto_guide_status_key(key.into());
    let target_mode = catalog.modes.iter().find(|mode| {
        !target_mode_id.is_empty()
            && mode.id == target_mode_id
            && driver_modes::is_monitor_auto_target_eligible(mode.width, mode.height)
    });
    let target_valid = target_mode.is_some();
    if !target_valid && !target_mode_id.is_empty() {
        ui.set_monitor_auto_target_mode_id("".into());
    }
    let target_label = target_mode.map(driver_mode_label).unwrap_or_default();
    ui.set_monitor_auto_target_valid(target_valid);
    ui.set_monitor_auto_target_label(target_label.into());
    let rows = catalog
        .modes
        .iter()
        .enumerate()
        .map(|(index, mode)| DriverModeRow {
            id: mode.id.clone().into(),
            label: driver_mode_label(mode).into(),
            hotkey_label: "".into(),
            hotkey_bound: false,
            order_index: index as i32,
            owned: mode.owned_by_valstretch,
            registered_existing: mode.registered_existing,
            active: mode.is_active_on(&catalog.target),
            auto_target_eligible: driver_modes::is_monitor_auto_target_eligible(
                mode.width,
                mode.height,
            ),
            auto_target: mode.id == target_mode_id
                && driver_modes::is_monitor_auto_target_eligible(mode.width, mode.height),
        })
        .collect::<Vec<_>>();
    log::debug!(
        "driver mode catalog -> UI: {} rows ({})",
        rows.len(),
        rows.iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    ui.set_driver_mode_rows(ModelRc::new(VecModel::from(rows)));
    log::debug!(
        "driver mode UI model row_count={}",
        ui.get_driver_mode_rows().row_count()
    );
    ui.invoke_sync_driver_hotkeys();
}

fn refresh_driver_mode_target_rows(ui: &AppWindow) {
    let target = ui.get_monitor_auto_target_mode_id().to_string();
    let mut valid = false;
    let mut target_label = String::new();
    let mut rows = ui.get_driver_mode_rows().iter().collect::<Vec<_>>();
    for row in &mut rows {
        row.auto_target = row.auto_target_eligible && row.id.as_str() == target;
        valid |= row.auto_target;
        if row.auto_target {
            target_label = row.label.to_string();
        }
    }
    ui.set_monitor_auto_target_valid(valid && !target.is_empty());
    ui.set_monitor_auto_target_label(target_label.into());
    ui.set_driver_mode_rows(ModelRc::new(VecModel::from(rows)));
}

fn driver_mode_label(mode: &driver_modes::CustomModeDescriptor) -> String {
    let refresh_hz = f64::from(mode.refresh_numerator) / f64::from(mode.refresh_denominator);
    format!("{}×{} · {:.0}Hz", mode.width, mode.height, refresh_hz)
}

pub(crate) fn driver_mode_row_label(ui: &AppWindow, mode_id: &str) -> Option<String> {
    ui.get_driver_mode_rows()
        .iter()
        .find(|row| row.id.as_str() == mode_id)
        .map(|row| row.label.to_string())
}

fn driver_mode_list_separator(language: Language) -> &'static str {
    match language {
        Language::ZhCn | Language::ZhTw | Language::ZhHk | Language::Ja => "、",
        Language::En | Language::Ko | Language::Ru => ", ",
    }
}

pub(crate) fn create_driver_modes_message(
    language: Language,
    modes: &[driver_modes::CreateModeResultItem],
) -> String {
    let groups = [
        (
            driver_modes::CreateModeOutcome::Created,
            "runtime.driver_modes_created",
        ),
        (
            driver_modes::CreateModeOutcome::CreatedWindowsUnpublished,
            "runtime.driver_modes_created_windows_unpublished",
        ),
        (
            driver_modes::CreateModeOutcome::ExistingModeRegistered,
            "runtime.driver_modes_reused",
        ),
        (
            driver_modes::CreateModeOutcome::AlreadyRegistered,
            "runtime.driver_modes_already_added",
        ),
    ];
    let separator = driver_mode_list_separator(language);
    let messages = groups
        .into_iter()
        .filter_map(|(outcome, key)| {
            let labels = modes
                .iter()
                .filter(|item| item.outcome == outcome)
                .map(|item| item.mode.display_label())
                .collect::<Vec<_>>();
            (!labels.is_empty()).then(|| i18n::tr(language, key, &[labels.join(separator)]))
        })
        .collect::<Vec<_>>();
    assert!(
        !messages.is_empty(),
        "driver mode creation result must contain at least one mode"
    );
    messages.join(" ")
}

pub(crate) fn delete_driver_mode_message(
    language: Language,
    mode: &driver_modes::DriverModeDetails,
    outcome: driver_modes::DeleteModeOutcome,
) -> String {
    let key = match outcome {
        driver_modes::DeleteModeOutcome::DriverCustomModeDeleted => "runtime.driver_mode_deleted",
        driver_modes::DeleteModeOutcome::LegacyNvidiaCatalogDeleted => {
            "runtime.driver_mode_legacy_nvidia_deleted"
        }
        driver_modes::DeleteModeOutcome::UnknownNvidiaCatalogDeleted => {
            "runtime.driver_mode_unknown_nvidia_deleted"
        }
        driver_modes::DeleteModeOutcome::ExistingModeUnregistered => {
            "runtime.driver_existing_mode_unregistered"
        }
    };
    i18n::tr(language, key, &[mode.display_label()])
}

pub(crate) fn report_driver_mode_error(ui: &AppWindow, key: &str, error: &anyhow::Error) {
    let message = tr(ui, key, [format!("{error:#}")]);
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

fn report_disable_monitors_elevation_error(ui: &AppWindow, error: &anyhow::Error) {
    let message = tr(
        ui,
        "runtime.monitors_disable_failed",
        [format!(
            "检查管理员权限失败: {error:#}。请确认 UAC 未被禁用，并重新触发本操作重试"
        )],
    );
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

fn report_monitor_state_elevation_error(ui: &AppWindow, instance_id: &str, error: &anyhow::Error) {
    let message = tr(
        ui,
        "runtime.monitor_state_change_failed",
        [
            instance_id.to_string(),
            format!(
                "检查管理员权限失败: {error:#}。请确认 UAC 未被禁用，然后再次切换该显示器状态重试"
            ),
        ],
    );
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

fn report_driver_mode_create_error(ui: &AppWindow, error: &anyhow::Error) {
    let message = if let Some(rejected) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<vs::custom_resolution::CtCalcRejected>())
    {
        tr(ui, rejected.i18n_key(), rejected.i18n_args())
    } else {
        tr(
            ui,
            "runtime.driver_modes_create_failed",
            [format!("{error:#}")],
        )
    };
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

pub(crate) fn set_driver_target_loading(ui: &AppWindow) {
    ui.set_driver_target_error(false);
    ui.set_driver_target_text(t(ui, "home.driver_target_unknown").into());
}

pub(crate) fn report_driver_mode_refresh_error(ui: &AppWindow, error: &anyhow::Error) {
    ui.set_driver_target_error(true);
    ui.set_driver_target_text(t(ui, "home.driver_target_failed").into());
    report_driver_mode_error(ui, "runtime.driver_modes_refresh_failed", error);
}

pub(crate) fn load_driver_mode_snapshot() -> anyhow::Result<(
    DriverModeCatalog,
    Option<display::DisplayModeSnapshot>,
    Option<usize>,
)> {
    let catalog = driver_modes::enumerate_primary_modes()?;
    let original = manual_display_state::load_saved_original()?;
    let monitor_count = present_monitor_count_for_hint();
    Ok((catalog, original, monitor_count))
}

fn load_startup_driver_mode_snapshot() -> anyhow::Result<(
    DriverModeCatalog,
    Option<display::DisplayModeSnapshot>,
    Option<usize>,
)> {
    let catalog = driver_modes::enumerate_primary_modes_after_startup()?;
    let original = manual_display_state::load_saved_original()?;
    let monitor_count = present_monitor_count_for_hint();
    Ok((catalog, original, monitor_count))
}

fn present_monitor_count_for_hint() -> Option<usize> {
    match monitor_device::enumerate_present_monitors() {
        Ok(monitors) => Some(monitors.len()),
        Err(error) => {
            log::warn!("读取 present Monitor 数量失败，隐藏多显示器提示: {error:#}");
            None
        }
    }
}

fn apply_monitor_panel_result(
    ui: &AppWindow,
    result: anyhow::Result<Vec<monitor_device::MonitorDeviceState>>,
) {
    match result {
        Ok(monitors) => {
            let count = monitors.len();
            let started = monitors.iter().filter(|monitor| monitor.started).count();
            let rows = monitors
                .into_iter()
                .map(|monitor| MonitorPanelRow {
                    instance_id: monitor.instance_id.into(),
                    started: monitor.started,
                    disableable: monitor.disableable,
                })
                .collect::<Vec<_>>();
            ui.set_monitor_panel_rows(ModelRc::new(VecModel::from(rows)));
            ui.set_monitor_panel_summary(
                tr(
                    ui,
                    "monitor_auto.device_count",
                    [
                        count.to_string(),
                        started.to_string(),
                        (count - started).to_string(),
                    ],
                )
                .into(),
            );
            ui.set_monitor_panel_error("".into());
        }
        Err(error) => {
            ui.set_monitor_panel_expanded(true);
            ui.set_monitor_panel_rows(ModelRc::new(VecModel::from(Vec::<MonitorPanelRow>::new())));
            ui.set_monitor_panel_summary(t(ui, "monitor_auto.status_unavailable").into());
            ui.set_monitor_panel_error(
                tr(
                    ui,
                    "runtime.monitor_panel_refresh_failed",
                    [format!("{error:#}")],
                )
                .into(),
            );
        }
    }
}

pub(crate) fn refresh_monitor_panel_async(ui: &AppWindow) {
    if ui.get_driver_mode_busy()
        || ui.get_monitor_panel_busy()
        || (ui.get_auto_mode()
            && !matches!(
                ui.get_monitor_auto_phase_key().as_str(),
                "monitor_auto.phase_waiting"
                    | "monitor_auto.phase_active"
                    | "monitor_auto.phase_changed"
            ))
        || MONITOR_STATUS_REFRESHING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return;
    }
    ui.set_monitor_panel_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = monitor_device::enumerate_present_monitors();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            apply_monitor_panel_result(&ui, result);
            ui.set_monitor_panel_busy(false);
        });
        MONITOR_STATUS_REFRESHING.store(false, Ordering::SeqCst);
    });
}

pub(crate) fn multi_monitor_hint_visible(monitor_count: Option<usize>) -> bool {
    monitor_count.is_some_and(|count| count >= 2)
}

pub(crate) fn apply_multi_monitor_hint(ui: &AppWindow, monitor_count: Option<usize>) {
    ui.set_monitor_auto_multi_monitor_detected(multi_monitor_hint_visible(monitor_count));
    if let Some(count) = monitor_count {
        ui.set_monitor_auto_monitor_count_text(count.to_string().into());
    }
}

pub(crate) fn initialize_driver_modes_at_startup(ui: &AppWindow) {
    if ui.get_driver_mode_busy() {
        return;
    }
    set_driver_target_loading(ui);
    ui.set_driver_mode_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = load_startup_driver_mode_snapshot();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_driver_mode_busy(false);
            match result {
                Ok((catalog, original, monitor_count)) => {
                    apply_driver_catalog(&ui, &catalog);
                    ui.set_original_mode_available(original.is_some());
                    apply_multi_monitor_hint(&ui, monitor_count);
                    ui.invoke_startup_driver_modes_ready();
                }
                Err(error) => {
                    let restoring_auto_mode = ui.get_auto_mode();
                    let error = if restoring_auto_mode {
                        ui.set_auto_mode(false);
                        ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                        error.context("开机恢复 Monitor 自动模式前无法读取主显示器，自动模式未启动")
                    } else {
                        error
                    };
                    report_driver_mode_refresh_error(&ui, &error);
                    if restoring_auto_mode {
                        save_settings(&ui);
                    }
                }
            }
        });
    });
}

pub(crate) fn refresh_driver_modes_async(ui: &AppWindow, notify: bool) {
    if ui.get_driver_mode_busy() || ui.get_auto_mode() {
        return;
    }
    set_driver_target_loading(ui);
    ui.set_driver_mode_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = load_driver_mode_snapshot();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_driver_mode_busy(false);
            match result {
                Ok((catalog, original, monitor_count)) => {
                    apply_driver_catalog(&ui, &catalog);
                    ui.set_original_mode_available(original.is_some());
                    apply_multi_monitor_hint(&ui, monitor_count);
                    if notify {
                        let message = tr(
                            &ui,
                            "runtime.driver_modes_refreshed",
                            [
                                catalog.target.vendor.display_name().to_string(),
                                catalog.modes.len().to_string(),
                            ],
                        );
                        push_log(&ui, &message);
                        set_status(&ui, &message, ToastKind::Success);
                    }
                }
                Err(error) => report_driver_mode_refresh_error(&ui, &error),
            }
        });
    });
}
