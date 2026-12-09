//! 自动模式桥接：开关控制、Monitor 自动事件分发、整页刷新与区服配置路径状态同步。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use vs::config;
use vs::elevation;
use vs::monitor_disable_auto::{
    MonitorDisableAuto, MonitorDisableAutoConfig, MonitorDisableAutoEvent, MonitorDisableAutoPhase,
};

use crate::{AppWindow, MonitorPanelRow, ToastKind};

use super::driver_panel::{
    apply_driver_catalog, apply_multi_monitor_hint, load_driver_mode_snapshot,
    refresh_driver_modes_async, refresh_monitor_panel_async, report_driver_mode_error,
    report_driver_mode_refresh_error, set_driver_target_loading,
};
use super::hotkeys::{
    manual_driver_hotkeys_enabled, replace_registered_driver_hotkeys, DriverHotkeyRuntime,
};
use super::settings_panel::{current_settings, format_validation_failed, save_settings};
use super::startup::{
    report_elevation_declined, request_monitor_elevation_async, MonitorElevationDecision,
    RuntimeElevationCheck,
};
use super::tray::{quit_application, TrayState};
use super::{
    format_error_line, lock_manual_monitor_slot, push_log, set_status, set_status_for_toggle, t,
    tr, AutoMonitorSlot, ManualMonitorSlot,
};

#[derive(Clone, Copy)]
pub(crate) struct AutoModeRuntime<'a> {
    pub(crate) monitor_slot: &'a AutoMonitorSlot,
    pub(crate) monitor_disable_slot: &'a ManualMonitorSlot,
    pub(crate) driver_hotkey_state: &'a Rc<RefCell<DriverHotkeyRuntime>>,
    pub(crate) tray_state: &'a Rc<RefCell<Option<TrayState>>>,
}

pub(crate) fn bind_callbacks(
    ui: &AppWindow,
    monitor_slot: &AutoMonitorSlot,
    monitor_disable_slot: &ManualMonitorSlot,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    {
        let ui_weak = ui.as_weak();
        ui.on_refresh_monitor_auto_config(move || {
            if let Some(ui) = ui_weak.upgrade() {
                refresh_monitor_auto_page_async(&ui);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_auto_mode_toggled(move |checked| {
            let ui = ui_weak.unwrap();
            set_auto_mode(
                &ui,
                AutoModeRuntime {
                    monitor_slot: &monitor_slot,
                    monitor_disable_slot: &monitor_disable_slot,
                    driver_hotkey_state: &driver_hotkey_state,
                    tray_state: &tray_state,
                },
                checked,
                true,
            );
        });
    }
}

pub(crate) fn refresh_monitor_auto_page_async(ui: &AppWindow) {
    if ui.get_auto_mode() || ui.get_auto_configuring() || ui.get_driver_mode_busy() {
        return;
    }
    set_driver_target_loading(ui);
    ui.set_auto_configuring(true);
    ui.set_driver_mode_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let driver_snapshot = load_driver_mode_snapshot();
        let cn = config::discover_cn_install_root().map(|path| path.display().to_string());
        let intl = config::discover_intl_install_root().map(|path| path.display().to_string());
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if let Some(path) = cn {
                ui.set_config_root_cn(path.clone().into());
                if ui.get_config_region() == 0 {
                    ui.set_config_root(path.into());
                }
            }
            if let Some(path) = intl {
                ui.set_config_root_intl(path.clone().into());
                if ui.get_config_region() == 1 {
                    ui.set_config_root(path.into());
                }
            }
            refresh_all_region_config_status(&ui);
            match driver_snapshot {
                Ok((catalog, original, monitor_count)) => {
                    apply_driver_catalog(&ui, &catalog);
                    ui.set_original_mode_available(original.is_some());
                    apply_multi_monitor_hint(&ui, monitor_count);
                    let message = t(&ui, "runtime.monitor_auto_config_refreshed");
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => report_driver_mode_refresh_error(&ui, &error),
            }
            save_settings(&ui);
            ui.set_auto_configuring(false);
            ui.set_driver_mode_busy(false);
        });
    });
}

/// 开启或关闭自动模式并持久化设置；`notify` 为 false 时仅更新状态文案，不弹 Toast。
pub(crate) fn set_auto_mode(
    ui: &AppWindow,
    runtime: AutoModeRuntime<'_>,
    checked: bool,
    notify: bool,
) {
    let AutoModeRuntime {
        monitor_slot,
        monitor_disable_slot,
        driver_hotkey_state,
        tray_state,
    } = runtime;
    if checked {
        let monitor_slot_for_elevation = monitor_slot.clone();
        let monitor_disable_slot_for_elevation = monitor_disable_slot.clone();
        let tray_state_for_elevation = tray_state.clone();
        match request_monitor_elevation_async(
            ui,
            elevation::ElevationPurpose::AutoMonitor,
            move |ui, decision| match decision {
                Ok(MonitorElevationDecision::Ready) => {}
                Ok(MonitorElevationDecision::Declined) => {
                    ui.set_auto_mode(false);
                    ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                    report_elevation_declined(ui);
                    save_settings(ui);
                }
                Ok(MonitorElevationDecision::Relaunched) => {
                    quit_application(
                        &monitor_slot_for_elevation,
                        &monitor_disable_slot_for_elevation,
                        &tray_state_for_elevation,
                    );
                }
                Err(error) => {
                    ui.set_auto_mode(false);
                    ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                    let message = tr(
                        ui,
                        "runtime.monitor_auto_enable_failed",
                        [format!(
                            "检查管理员权限失败: {error:#}。请确认 UAC 未被禁用，并重新触发自动模式重试"
                        )],
                    );
                    push_log(ui, &format_error_line(ui, &message));
                    set_status(ui, &message, ToastKind::Error);
                    save_settings(ui);
                }
            },
        ) {
            Ok(RuntimeElevationCheck::Ready) => {}
            Ok(RuntimeElevationCheck::Prompting) => {
                // 提权确认框在后台线程异步展示；先恢复开关状态，避免误将未生效的 auto_mode 持久化。
                if ui.get_auto_mode() {
                    ui.set_auto_mode(false);
                }
                return;
            }
            Err(error) => {
                ui.set_auto_mode(false);
                ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                let message = tr(
                    ui,
                    "runtime.monitor_auto_enable_failed",
                    [format!(
                        "检查管理员权限失败: {error:#}。请确认 UAC 未被禁用，并重新触发自动模式重试"
                    )],
                );
                push_log(ui, &format_error_line(ui, &message));
                set_status(ui, &message, ToastKind::Error);
                save_settings(ui);
                return;
            }
        }

        let finished = monitor_slot
            .borrow()
            .as_ref()
            .is_some_and(MonitorDisableAuto::is_finished);
        if finished {
            if let Some(mut monitor) = monitor_slot.borrow_mut().take() {
                monitor.stop();
            }
        }
        if monitor_slot.borrow().is_some() {
            save_settings(ui);
            return;
        }

        let settings = match current_settings(ui) {
            Ok(settings) => settings,
            Err(e) => {
                ui.set_auto_mode(false);
                ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                let message = format_validation_failed(ui, &e);
                push_log(ui, &message);
                set_status(ui, &message, ToastKind::Error);
                save_settings(ui);
                return;
            }
        };

        refresh_all_region_config_status(ui);
        ui.set_monitor_auto_phase_key("monitor_auto.phase_preparing".into());
        let cfg = MonitorDisableAutoConfig {
            config_root_cn: PathBuf::from(&settings.config_root_cn),
            config_root_intl: PathBuf::from(&settings.config_root_intl),
            target_mode_id: settings.monitor_auto_target_mode_id.clone(),
            guide_delay: Duration::from_millis(settings.monitor_auto_guide_delay_ms as u64),
            poll_interval: Duration::from_millis(settings.poll_interval_ms as u64),
            modify_cfg: settings.monitor_auto_modify_cfg,
            window_mode: settings.monitor_auto_window_mode,
            fill: settings.monitor_auto_fill,
        };
        let manual_route = lock_manual_monitor_slot(monitor_disable_slot).take();
        if let Some(mut active) = manual_route {
            match active.restore() {
                Ok(()) => {
                    ui.set_monitor_route_active(false);
                    push_log(ui, &t(ui, "runtime.monitor_auto_manual_route_restored"));
                }
                Err(error) => {
                    *lock_manual_monitor_slot(monitor_disable_slot) = Some(active);
                    ui.set_monitor_route_active(true);
                    ui.set_auto_mode(false);
                    ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                    let message = tr(
                        ui,
                        "runtime.monitor_auto_manual_route_restore_failed",
                        [format!("{error:#}")],
                    );
                    push_log(ui, &format_error_line(ui, &message));
                    set_status(ui, &message, ToastKind::Error);
                    save_settings(ui);
                    return;
                }
            }
        }
        if let Err(error) =
            replace_registered_driver_hotkeys(ui, driver_hotkey_state, tray_state, false)
        {
            ui.set_auto_mode(false);
            ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
            report_driver_mode_error(ui, "runtime.driver_hotkey_register_failed", &error);
            save_settings(ui);
            return;
        }
        let ui_weak_cb = ui.as_weak();
        let monitor = match MonitorDisableAuto::start(cfg, move |event| {
            let weak = ui_weak_cb.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| handle_monitor_auto_event(&ui, event));
        }) {
            Ok(monitor) => monitor,
            Err(error) => {
                if let Err(restore_error) = replace_registered_driver_hotkeys(
                    ui,
                    driver_hotkey_state,
                    tray_state,
                    manual_driver_hotkeys_enabled(ui),
                ) {
                    report_driver_mode_error(
                        ui,
                        "runtime.driver_hotkey_register_failed",
                        &restore_error,
                    );
                }
                ui.set_auto_mode(false);
                ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                let message = tr(
                    ui,
                    "runtime.monitor_auto_enable_failed",
                    [format!("{error:#}")],
                );
                push_log(ui, &format_error_line(ui, &message));
                set_status(ui, &message, ToastKind::Error);
                save_settings(ui);
                return;
            }
        };
        *monitor_slot.borrow_mut() = Some(monitor);

        if !ui.get_auto_mode() {
            ui.set_auto_mode(true);
        }
        set_status_for_toggle(
            ui,
            &t(ui, "runtime.auto_mode_enabled_status"),
            ToastKind::Info,
            notify,
        );
        push_log(ui, &t(ui, "runtime.auto_mode_enabled_log"));
        save_settings(ui);
    } else {
        if let Some(mut mon) = monitor_slot.borrow_mut().take() {
            mon.stop();
        }
        if ui.get_auto_mode() {
            ui.set_auto_mode(false);
        }
        ui.set_monitor_auto_phase_key("monitor_auto.phase_disabled".into());
        refresh_all_region_config_status(ui);
        refresh_driver_modes_async(ui, false);
        if let Err(error) = replace_registered_driver_hotkeys(
            ui,
            driver_hotkey_state,
            tray_state,
            manual_driver_hotkeys_enabled(ui),
        ) {
            report_driver_mode_error(ui, "runtime.driver_hotkey_register_failed", &error);
        }
        set_status_for_toggle(
            ui,
            &t(ui, "runtime.auto_mode_disabled_status"),
            ToastKind::Info,
            notify,
        );
        push_log(ui, &t(ui, "runtime.auto_mode_disabled_log"));
        save_settings(ui);
    }
}

fn handle_monitor_auto_event(ui: &AppWindow, event: MonitorDisableAutoEvent) {
    match event {
        MonitorDisableAutoEvent::ModesPrepared(catalog) => apply_driver_catalog(ui, &catalog),
        MonitorDisableAutoEvent::Phase { phase, pid } => {
            let key = match phase {
                MonitorDisableAutoPhase::WaitingForGame => "monitor_auto.phase_waiting",
                MonitorDisableAutoPhase::RecheckingPrerequisites => "monitor_auto.phase_rechecking",
                MonitorDisableAutoPhase::WaitingForGameWindow => {
                    "monitor_auto.phase_waiting_window"
                }
                MonitorDisableAutoPhase::DisablingMonitors => {
                    "monitor_auto.phase_disabling_monitors"
                }
                MonitorDisableAutoPhase::SwitchingGuideMode => "monitor_auto.phase_switching_guide",
                MonitorDisableAutoPhase::WaitingForGuideWindow => {
                    "monitor_auto.phase_waiting_guide_window"
                }
                MonitorDisableAutoPhase::WaitingForGuideDelay => {
                    "monitor_auto.phase_waiting_guide_delay"
                }
                MonitorDisableAutoPhase::SwitchingTargetMode => {
                    "monitor_auto.phase_switching_target"
                }
                MonitorDisableAutoPhase::Active => "monitor_auto.phase_active",
                MonitorDisableAutoPhase::Restoring => "monitor_auto.phase_restoring",
                MonitorDisableAutoPhase::FailedForPid => "monitor_auto.phase_failed_pid",
                MonitorDisableAutoPhase::Stopped => "monitor_auto.phase_disabled",
            };
            ui.set_monitor_auto_phase_key(key.into());
            match phase {
                MonitorDisableAutoPhase::RecheckingPrerequisites
                | MonitorDisableAutoPhase::WaitingForGameWindow
                | MonitorDisableAutoPhase::DisablingMonitors
                | MonitorDisableAutoPhase::SwitchingGuideMode
                | MonitorDisableAutoPhase::WaitingForGuideWindow
                | MonitorDisableAutoPhase::WaitingForGuideDelay
                | MonitorDisableAutoPhase::SwitchingTargetMode
                | MonitorDisableAutoPhase::Active
                | MonitorDisableAutoPhase::Restoring => {
                    ui.set_monitor_panel_rows(ModelRc::new(VecModel::from(
                        Vec::<MonitorPanelRow>::new(),
                    )));
                    ui.set_monitor_panel_summary(t(ui, "monitor_auto.status_syncing").into());
                    ui.set_monitor_panel_busy(true);
                }
                MonitorDisableAutoPhase::WaitingForGame
                | MonitorDisableAutoPhase::FailedForPid
                | MonitorDisableAutoPhase::Stopped => {
                    ui.set_monitor_panel_busy(false);
                    refresh_monitor_panel_async(ui);
                }
            }
            ui.set_game_running(matches!(
                phase,
                MonitorDisableAutoPhase::RecheckingPrerequisites
                    | MonitorDisableAutoPhase::WaitingForGameWindow
                    | MonitorDisableAutoPhase::DisablingMonitors
                    | MonitorDisableAutoPhase::SwitchingGuideMode
                    | MonitorDisableAutoPhase::WaitingForGuideWindow
                    | MonitorDisableAutoPhase::WaitingForGuideDelay
                    | MonitorDisableAutoPhase::SwitchingTargetMode
                    | MonitorDisableAutoPhase::Active
            ));
            if let Some(pid) = pid {
                push_log(
                    ui,
                    &tr(
                        ui,
                        "runtime.monitor_auto_phase",
                        [pid.to_string(), t(ui, key)],
                    ),
                );
            }
        }
        MonitorDisableAutoEvent::Applied {
            pid,
            original: _,
            target,
        } => {
            ui.set_monitor_panel_busy(false);
            refresh_monitor_panel_async(ui);
            ui.set_game_running(true);
            let message = tr(
                ui,
                "runtime.monitor_auto_applied",
                [
                    pid.to_string(),
                    target.display_mode.width.to_string(),
                    target.display_mode.height.to_string(),
                    target.display_mode.display_frequency.to_string(),
                ],
            );
            push_log(ui, &message);
            set_status(ui, &message, ToastKind::Success);
        }
        MonitorDisableAutoEvent::DisplayObserved {
            matches_target,
            desktop: _,
            detail,
        } => {
            let key = if matches_target {
                "monitor_auto.phase_active"
            } else {
                "monitor_auto.phase_changed"
            };
            ui.set_monitor_auto_phase_key(key.into());
            push_log(ui, &detail);
        }
        MonitorDisableAutoEvent::Restored { original } => {
            ui.set_monitor_panel_busy(false);
            refresh_monitor_panel_async(ui);
            ui.set_game_running(false);
            let message = tr(
                ui,
                "runtime.monitor_auto_restored",
                [original.width.to_string(), original.height.to_string()],
            );
            push_log(ui, &message);
            set_status(ui, &message, ToastKind::Success);
        }
        MonitorDisableAutoEvent::ConfigWarning { region, detail } => {
            let region_name = region
                .map(|region| match region {
                    vs::process::GameRegion::Cn => t(ui, "region.cn"),
                    vs::process::GameRegion::Intl => t(ui, "region.intl"),
                })
                .unwrap_or_else(|| t(ui, "region.unknown"));
            let message = tr(
                ui,
                "runtime.monitor_auto_config_optional_warning",
                [region_name, detail],
            );
            push_log(ui, &message);
            set_status(ui, &message, ToastKind::Warning);
        }
        MonitorDisableAutoEvent::ConfigReasserted { files } => {
            refresh_all_region_config_status(ui);
            push_log(
                ui,
                &tr(
                    ui,
                    "runtime.monitor_auto_config_reasserted",
                    [files.to_string()],
                ),
            );
        }
        MonitorDisableAutoEvent::FailedForPid { pid, error } => {
            ui.set_monitor_panel_busy(false);
            refresh_monitor_panel_async(ui);
            ui.set_game_running(true);
            ui.set_monitor_auto_phase_key("monitor_auto.phase_failed_pid".into());
            let message = tr(
                ui,
                "runtime.monitor_auto_failed_for_pid",
                [pid.to_string(), error],
            );
            push_log(ui, &format_error_line(ui, &message));
            set_status(ui, &message, ToastKind::Error);
        }
        MonitorDisableAutoEvent::Fatal(error) => {
            ui.set_monitor_panel_busy(false);
            refresh_monitor_panel_async(ui);
            let message = tr(ui, "runtime.monitor_auto_fatal", [error]);
            push_log(ui, &format_error_line(ui, &message));
            ui.invoke_auto_mode_toggled(false);
            ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
            set_status(ui, &message, ToastKind::Error);
        }
        MonitorDisableAutoEvent::Log(message) => push_log(ui, &message),
    }
}

pub(crate) fn region_root(ui: &AppWindow, region: i32) -> PathBuf {
    let value = match region {
        0 => ui.get_config_root_cn(),
        1 => ui.get_config_root_intl(),
        _ => "".into(),
    };
    PathBuf::from(value.to_string())
}

fn game_region(region: i32) -> vs::process::GameRegion {
    match region {
        1 => vs::process::GameRegion::Intl,
        _ => vs::process::GameRegion::Cn,
    }
}

fn set_ini_files(ui: &AppWindow, files: &[PathBuf]) {
    let model: Vec<SharedString> = files
        .iter()
        .map(|p| SharedString::from(p.display().to_string()))
        .collect();
    ui.set_ini_files(ModelRc::new(VecModel::from(model)));
}

pub(crate) fn update_region_ini_files(ui: &AppWindow, region: i32, files: &[PathBuf]) {
    if ui.get_config_region() == region {
        set_ini_files(ui, files);
    }
}

pub(crate) fn refresh_ini_files_for_region(ui: &AppWindow, region: i32) -> Vec<PathBuf> {
    let root = region_root(ui, region);
    let files = if root.as_os_str().is_empty() {
        Vec::new()
    } else {
        config::find_ini_files(&root, game_region(region))
    };
    update_region_ini_files(ui, region, &files);
    files
}

pub(crate) fn refresh_all_region_config_status(ui: &AppWindow) {
    for region in [0, 1] {
        refresh_ini_files_for_region(ui, region);
    }
}

pub(crate) fn config_region_name(ui: &AppWindow, region: i32) -> String {
    match region {
        0 => t(ui, "region.cn"),
        1 => t(ui, "region.intl"),
        _ => t(ui, "region.current"),
    }
}

pub(crate) fn format_auto_detected_existing(ui: &AppWindow, region: i32, count: usize) -> String {
    tr(
        ui,
        "runtime.auto_detected_existing",
        [config_region_name(ui, region), count.to_string()],
    )
}

pub(crate) fn format_auto_configuring(ui: &AppWindow, region_name: &str) -> String {
    tr(ui, "runtime.auto_configuring", [region_name])
}

pub(crate) fn format_auto_configure_no_files(ui: &AppWindow, region_name: &str) -> String {
    tr(ui, "runtime.auto_configure_no_files", [region_name])
}

pub(crate) fn format_auto_configure_done(
    ui: &AppWindow,
    region_name: &str,
    count: usize,
) -> String {
    tr(
        ui,
        "runtime.auto_configure_done",
        [region_name.to_string(), count.to_string()],
    )
}

pub(crate) fn format_auto_configure_not_found(ui: &AppWindow, region_name: &str) -> String {
    tr(ui, "runtime.auto_configure_not_found", [region_name])
}

pub(crate) fn format_region_switched_found(ui: &AppWindow, count: usize) -> String {
    tr(ui, "runtime.region_switched_found", [count.to_string()])
}
