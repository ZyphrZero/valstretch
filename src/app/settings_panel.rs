//! 设置同步、显卡缩放读写、Windows 性能优化、目录/区服管理、诊断导出与灵敏度换算。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::ComponentHandle;

use vs::autostart;
use vs::config;
use vs::i18n::{self, Language};
use vs::performance::{self, PerformanceOption, PerformanceStatus};
use vs::scaling::{
    self, AmdScalingMethod, AmdScalingSettings, NvidiaScalingSettings, ScalingDevice,
    ScalingMethod, ScalingVendor,
};
use vs::sensitivity::{self, SensitivityConversion};
use vs::settings::{Settings, SettingsValidationError};

use crate::{AppWindow, ToastKind, ToastWindow};

use super::auto_bridge::{
    config_region_name, format_auto_configure_done, format_auto_configure_no_files,
    format_auto_configure_not_found, format_auto_configuring, format_auto_detected_existing,
    format_region_switched_found, refresh_ini_files_for_region, region_root,
    update_region_ini_files,
};
use super::tray::{sync_tray_text, TrayState};
use super::window::{apply_ui_animation_preference, browse_folder, open_config_directory};
use super::{format_error_line, push_log, set_status, t, tr, PendingBoolUpdate, PendingIntUpdate};

pub(crate) struct InitialScalingState {
    pub(crate) vendor: Option<ScalingVendor>,
    pub(crate) nvidia: NvidiaScalingSettings,
    pub(crate) amd: AmdScalingSettings,
}

/// 将已加载的持久化设置同步到主窗口和通知窗口，并读取当前显卡缩放状态。
pub(crate) fn apply_initial_settings(
    ui: &AppWindow,
    toast: &ToastWindow,
    saved: &mut Settings,
) -> InitialScalingState {
    let active_config_root = if saved.config_region == 0 {
        &saved.config_root_cn
    } else {
        &saved.config_root_intl
    };
    ui.set_config_root_cn(saved.config_root_cn.clone().into());
    ui.set_config_root_intl(saved.config_root_intl.clone().into());
    ui.set_config_region(saved.config_region);
    ui.set_monitor_auto_target_mode_id(saved.monitor_auto_target_mode_id.clone().into());
    ui.set_monitor_auto_guide_delay_ms(saved.monitor_auto_guide_delay_ms as i32);
    ui.set_monitor_auto_modify_cfg(saved.monitor_auto_modify_cfg);
    ui.set_monitor_auto_window_mode(saved.monitor_auto_window_mode);
    ui.set_monitor_auto_fill(saved.monitor_auto_fill);
    ui.set_config_root(active_config_root.clone().into());
    ui.set_auto_mode(saved.auto_mode);
    ui.set_mode(saved.mode);
    ui.set_show_log(saved.show_log);
    ui.set_launch_at_startup(saved.launch_at_startup);
    ui.set_startup_minimized_to_tray(saved.startup_minimized_to_tray);
    ui.set_close_to_tray(saved.close_to_tray);
    ui.set_dark_mode(saved.dark_mode);
    ui.set_ui_animations(saved.ui_animations);
    apply_ui_animation_preference(saved.ui_animations);
    toast.set_dark_mode(saved.dark_mode);
    ui.set_language(saved.language);
    ui.set_notify_enabled(saved.notify_enabled);
    ui.set_notify_position(saved.notify_position);
    ui.set_notify_duration_secs(saved.notify_duration_secs as i32);
    ui.set_poll_interval_ms(saved.poll_interval_ms as i32);

    let scaling_state = sync_initial_scaling_from_driver(ui, saved);

    ui.set_donation_url(
        option_env!("VALSTRETCH_DONATION_URL")
            .unwrap_or("https://ko-fi.com/zyphrzero")
            .into(),
    );
    ui.set_disclaimer_seen(saved.disclaimer_seen);
    if !saved.disclaimer_seen {
        ui.set_disclaimer_visible(true);
    }

    // 启动时分别检测国服 / 国际服配置。
    for region in [0, 1] {
        let files = refresh_ini_files_for_region(ui, region);
        if !files.is_empty() {
            push_log(ui, &format_auto_detected_existing(ui, region, files.len()));
        }
    }

    scaling_state
}

fn sync_initial_scaling_from_driver(ui: &AppWindow, saved: &mut Settings) -> InitialScalingState {
    let mut driver_settings_changed = false;
    let mut nvidia_scaling_settings = NvidiaScalingSettings {
        method: ScalingMethod::from_ui_index(saved.scaling_method)
            .expect("Settings::load 已校验 scaling_method"),
        device: ScalingDevice::from_ui_index(saved.scaling_device)
            .expect("Settings::load 已校验 scaling_device"),
    };
    let mut scaling_override = saved.scaling_override;
    let mut amd_scaling_settings = AmdScalingSettings {
        method: AmdScalingMethod::from_ui_index(saved.amd_scaling_method)
            .expect("Settings::load 已校验 amd_scaling_method"),
        gpu_scaling: saved.amd_gpu_scaling,
        integer_scaling: saved.amd_integer_scaling,
        hdcp: saved.amd_hdcp,
    };
    let detected_scaling_vendor = match scaling::detect_primary_scaling_vendor() {
        Ok(vendor) => {
            ui.set_scaling_vendor(vendor.ui_index());
            Some(vendor)
        }
        Err(error) => {
            let message = format!("{error:#}");
            log::warn!("检测主显示器显卡缩放后端失败: {message}");
            ui.set_scaling_vendor(0);
            ui.set_scaling_settings_available(false);
            ui.set_scaling_settings_error(message.into());
            None
        }
    };

    match detected_scaling_vendor {
        Some(ScalingVendor::Nvidia) => {
            let settings_result = scaling::get_primary_scaling_settings();
            let override_result = scaling::get_primary_scaling_override();
            match (settings_result, override_result) {
                (Ok(settings), Ok(enabled)) => {
                    nvidia_scaling_settings = settings;
                    scaling_override = enabled;
                    let method = settings.method.ui_index();
                    let device = settings.device.ui_index();
                    if saved.scaling_method != method
                        || saved.scaling_device != device
                        || saved.scaling_override != enabled
                    {
                        saved.scaling_method = method;
                        saved.scaling_device = device;
                        saved.scaling_override = enabled;
                        driver_settings_changed = true;
                    }
                    ui.set_scaling_settings_available(true);
                    ui.set_scaling_settings_error("".into());
                }
                (settings, override_state) => {
                    let message = format_nvidia_scaling_read_error(&settings, &override_state);
                    log::warn!("{message}");
                    ui.set_scaling_settings_available(false);
                    ui.set_scaling_settings_error(message.into());
                }
            }
        }
        Some(ScalingVendor::Amd) => match scaling::get_primary_amd_scaling_settings() {
            Ok(settings) => {
                amd_scaling_settings = settings;
                let method = settings.method.ui_index();
                if saved.amd_scaling_method != method
                    || saved.amd_gpu_scaling != settings.gpu_scaling
                    || saved.amd_integer_scaling != settings.integer_scaling
                    || saved.amd_hdcp != settings.hdcp
                {
                    saved.amd_scaling_method = method;
                    saved.amd_gpu_scaling = settings.gpu_scaling;
                    saved.amd_integer_scaling = settings.integer_scaling;
                    saved.amd_hdcp = settings.hdcp;
                    driver_settings_changed = true;
                }
                ui.set_scaling_settings_available(true);
                ui.set_scaling_settings_error("".into());
            }
            Err(error) => {
                let message = format!("{error:#}");
                log::warn!("读取 AMD 显示缩放设置失败: {message}");
                ui.set_scaling_settings_available(false);
                ui.set_scaling_settings_error(message.into());
            }
        },
        None => {}
    }

    ui.set_scaling_method(nvidia_scaling_settings.method.ui_index());
    ui.set_scaling_device(nvidia_scaling_settings.device.ui_index());
    ui.set_scaling_override(scaling_override);
    ui.set_amd_scaling_method(amd_scaling_settings.method.ui_index());
    ui.set_amd_gpu_scaling(amd_scaling_settings.gpu_scaling);
    ui.set_amd_integer_scaling(amd_scaling_settings.integer_scaling);
    ui.set_amd_hdcp(amd_scaling_settings.hdcp);
    if driver_settings_changed {
        if let Err(e) = saved.save() {
            log::warn!("保存显卡缩放设置状态失败: {e:#}");
        }
    }

    InitialScalingState {
        vendor: detected_scaling_vendor,
        nvidia: nvidia_scaling_settings,
        amd: amd_scaling_settings,
    }
}

pub(crate) fn bind_callbacks(
    ui: &AppWindow,
    saved: &Settings,
    initial_scaling: InitialScalingState,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    bind_performance_callbacks(ui);
    bind_directory_and_diagnostics_callbacks(ui);
    bind_nvidia_scaling_callbacks(ui, initial_scaling.nvidia);
    bind_amd_scaling_callbacks(ui, initial_scaling.vendor, initial_scaling.amd);
    bind_general_settings_callbacks(ui, saved, tray_state);
}

fn bind_performance_callbacks(ui: &AppWindow) {
    {
        let ui_weak = ui.as_weak();
        ui.on_refresh_performance(move || {
            let ui = ui_weak.unwrap();
            if ui.get_performance_busy() {
                return;
            }
            ui.set_performance_busy(true);
            ui.set_performance_error("".into());
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let result = performance::query_status();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_performance_busy(false);
                    match result {
                        Ok(status) => {
                            set_performance_status(&ui, status);
                            push_log(&ui, &t(&ui, "runtime.performance_refreshed"));
                        }
                        Err(error) => {
                            report_performance_error(
                                &ui,
                                "runtime.performance_refresh_failed",
                                error,
                            );
                        }
                    }
                });
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_set_performance_option(move |option_index, enabled| {
            let ui = ui_weak.unwrap();
            if ui.get_performance_busy() {
                return;
            }
            let option = match option_index {
                0 => PerformanceOption::GameMode,
                1 => PerformanceOption::DisableGameBarController,
                2 => PerformanceOption::DisableCapture,
                3 => PerformanceOption::HighPerformancePowerPlan,
                _ => {
                    report_performance_error(
                        &ui,
                        "runtime.performance_apply_failed",
                        anyhow::anyhow!(
                            "未知性能选项索引 {option_index}；请重新打开性能页面后重试，如仍出现请更新或重新安装 ValStretch"
                        ),
                    );
                    return;
                }
            };
            ui.set_performance_busy(true);
            ui.set_performance_error("".into());
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let result = performance::set_option(option, enabled);
                let refreshed_after_error =
                    result.as_ref().err().map(|_| performance::query_status());
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_performance_busy(false);
                    match result {
                        Ok(status) => {
                            set_performance_status(&ui, status);
                            let message = t(&ui, "runtime.performance_applied");
                            push_log(&ui, &message);
                            set_status(&ui, &message, ToastKind::Success);
                        }
                        Err(error) => {
                            let error = merge_performance_failure_state(
                                &ui,
                                error,
                                refreshed_after_error,
                            );
                            report_performance_error(
                                &ui,
                                "runtime.performance_apply_failed",
                                error,
                            );
                        }
                    }
                });
            });
        });
    }
}

fn bind_directory_and_diagnostics_callbacks(ui: &AppWindow) {
    {
        let ui_weak = ui.as_weak();
        ui.on_browse_folder(move || {
            let ui = ui_weak.unwrap();
            if ui.get_auto_mode() {
                return;
            }
            if let Some(path) = browse_folder(&ui) {
                // `changed config-root` 会同步对应区服槽并触发一次持久化，避免提前写入旧槽位。
                ui.set_config_root(path.into());
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_open_config_directory(move || {
            if let Some(ui) = ui_weak.upgrade() {
                open_config_directory(&ui);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_export_diagnostics(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if ui.get_diagnostics_exporting() {
                return;
            }
            ui.set_diagnostics_exporting(true);
            let title = t(&ui, "diagnostics.export");
            let language = Language::from_index(ui.get_language());
            let ui_weak = ui.as_weak();
            std::thread::spawn(move || {
                #[cfg(windows)]
                let result = rfd::FileDialog::new()
                    .set_title(&title)
                    .add_filter("ZIP", &["zip"])
                    .set_file_name(format!(
                        "ValStretch-diagnostics-{}.zip",
                        chrono::Local::now().format("%Y%m%d-%H%M%S")
                    ))
                    .save_file()
                    .map(|path| vs::diagnostics::export_report(&path));
                #[cfg(not(windows))]
                let result: Option<
                    anyhow::Result<vs::diagnostics::ExportedReport>,
                > = {
                    let _ = title;
                    Some(Err(anyhow::anyhow!(
                        "诊断报告导出仅支持 Windows；请在 Windows 版本中重试"
                    )))
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = ui_weak.upgrade() else {
                        return;
                    };
                    ui.set_diagnostics_exporting(false);
                    if let Some(result) = result {
                        let (message, kind) = match result {
                            Ok(report) => (
                                i18n::tr(
                                    language,
                                    "diagnostics.exported",
                                    &[
                                        &report.path.display().to_string(),
                                        &report.warnings.to_string(),
                                    ],
                                ),
                                ToastKind::Success,
                            ),
                            Err(error) => (format!("{error:#}"), ToastKind::Error),
                        };
                        push_log(&ui, &message);
                        set_status(&ui, &message, kind);
                    }
                });
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_auto_configure(move || {
            let ui = ui_weak.unwrap();
            if ui.get_auto_configuring() || ui.get_auto_mode() {
                return;
            }

            let region = ui.get_config_region();
            let region_name = config_region_name(&ui, region);
            ui.set_auto_configuring(true);
            push_log(&ui, &format_auto_configuring(&ui, &region_name));

            let ui_weak_thread = ui.as_weak();
            std::thread::spawn(move || {
                let discovered_root = match region {
                    0 => config::discover_cn_install_root(),
                    1 => config::discover_intl_install_root(),
                    _ => None,
                }
                .map(|p| p.display().to_string());

                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = ui_weak_thread.upgrade() else {
                        return;
                    };

                    let region_name = config_region_name(&ui, region);
                    if let Some(root) = discovered_root {
                        match region {
                            0 => ui.set_config_root_cn(root.clone().into()),
                            1 => ui.set_config_root_intl(root.clone().into()),
                            _ => {}
                        }
                        if ui.get_config_region() == region {
                            ui.set_config_root(root.clone().into());
                        }
                        let files = refresh_ini_files_for_region(&ui, region);
                        if files.is_empty() {
                            push_log(&ui, &format_auto_configure_no_files(&ui, &region_name));
                        } else {
                            push_log(
                                &ui,
                                &format_auto_configure_done(&ui, &region_name, files.len()),
                            );
                        }
                    } else {
                        update_region_ini_files(&ui, region, &[]);
                        push_log(&ui, &format_auto_configure_not_found(&ui, &region_name));
                    }

                    ui.set_auto_configuring(false);
                    save_settings(&ui);
                });
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_config_root_changed(move || {
            let ui = ui_weak.unwrap();
            if ui.get_syncing_config_root_from_region() {
                return;
            }
            refresh_ini_files_for_region(&ui, ui.get_config_region());
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_config_region_changed(move || {
            let ui = ui_weak.unwrap();
            let region = ui.get_config_region();
            let root = region_root(&ui, region);
            let files = refresh_ini_files_for_region(&ui, region);
            if root.as_os_str().is_empty() {
                push_log(&ui, &t(&ui, "runtime.region_switched_no_path"));
            } else if files.is_empty() {
                push_log(&ui, &t(&ui, "runtime.region_switched_no_ini"));
            } else {
                push_log(&ui, &format_region_switched_found(&ui, files.len()));
            }
        });
    }
}

fn bind_nvidia_scaling_callbacks(ui: &AppWindow, initial: NvidiaScalingSettings) {
    let current_nvidia = Rc::new(Cell::new(initial));
    let pending_method = Rc::new(PendingIntUpdate::default());
    let pending_device = Rc::new(PendingIntUpdate::default());
    let pending_override = Rc::new(PendingBoolUpdate::default());

    {
        let ui_weak = ui.as_weak();
        let current = current_nvidia.clone();
        let pending = pending_method.clone();
        ui.on_scaling_method_changed(move |index| {
            if pending.consume(index) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let Some(method) = ScalingMethod::from_ui_index(index) else {
                log::error!("UI 返回无效 NVIDIA 缩放模式序号: {index}");
                return;
            };

            let previous = current.get();
            let next = NvidiaScalingSettings {
                method,
                device: previous.device,
            };
            match scaling::set_primary_scaling_settings(next) {
                Ok(()) => {
                    current.set(next);
                    let message = format_nvidia_scaling_updated(&ui, next);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(e) => {
                    pending.mark(previous.method.ui_index());
                    ui.set_scaling_method(previous.method.ui_index());
                    let message = tr(
                        &ui,
                        "monitor.scaling_settings_update_failed",
                        [e.to_string()],
                    );
                    push_log(&ui, &format_error_line(&ui, &message));
                    set_status(&ui, &message, ToastKind::Error);
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let current = current_nvidia.clone();
        let pending = pending_device.clone();
        ui.on_scaling_device_changed(move |index| {
            if pending.consume(index) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let Some(device) = ScalingDevice::from_ui_index(index) else {
                log::error!("UI 返回无效 NVIDIA 缩放设备序号: {index}");
                return;
            };

            let previous = current.get();
            let next = NvidiaScalingSettings {
                method: previous.method,
                device,
            };
            match scaling::set_primary_scaling_settings(next) {
                Ok(()) => {
                    current.set(next);
                    let message = format_nvidia_scaling_updated(&ui, next);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(e) => {
                    pending.mark(previous.device.ui_index());
                    ui.set_scaling_device(previous.device.ui_index());
                    let message = tr(
                        &ui,
                        "monitor.scaling_settings_update_failed",
                        [e.to_string()],
                    );
                    push_log(&ui, &format_error_line(&ui, &message));
                    set_status(&ui, &message, ToastKind::Error);
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let pending = pending_override.clone();
        ui.on_scaling_override_changed(move |enabled| {
            if pending.consume(enabled) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };

            match scaling::set_primary_scaling_override(enabled) {
                Ok(()) => {
                    let key = if enabled {
                        "monitor.scaling_override_enabled"
                    } else {
                        "monitor.scaling_override_disabled"
                    };
                    let message = t(&ui, key);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(e) => {
                    pending.mark(!enabled);
                    ui.set_scaling_override(!enabled);
                    let key = if enabled {
                        "monitor.scaling_override_enable_failed"
                    } else {
                        "monitor.scaling_override_disable_failed"
                    };
                    let message = tr(&ui, key, [e.to_string()]);
                    push_log(&ui, &format_error_line(&ui, &message));
                    set_status(&ui, &message, ToastKind::Error);
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let current = current_nvidia;
        ui.on_sync_scaling_settings(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let settings_result = scaling::get_primary_scaling_settings();
            let override_result = scaling::get_primary_scaling_override();
            match (settings_result, override_result) {
                (Ok(settings), Ok(enabled)) => {
                    current.set(settings);
                    let method = settings.method.ui_index();
                    let device = settings.device.ui_index();
                    if method != ui.get_scaling_method() {
                        pending_method.mark(method);
                        ui.set_scaling_method(method);
                    }
                    if device != ui.get_scaling_device() {
                        pending_device.mark(device);
                        ui.set_scaling_device(device);
                    }
                    if enabled != ui.get_scaling_override() {
                        pending_override.mark(enabled);
                        ui.set_scaling_override(enabled);
                    }
                    ui.set_scaling_settings_available(true);
                    ui.set_scaling_settings_error("".into());
                }
                (settings, override_state) => {
                    let message = format_nvidia_scaling_read_error(&settings, &override_state);
                    log::warn!("{message}");
                    ui.set_scaling_settings_available(false);
                    ui.set_scaling_settings_error(message.into());
                }
            }
        });
    }
}

fn bind_amd_scaling_callbacks(
    ui: &AppWindow,
    detected_vendor: Option<ScalingVendor>,
    initial: AmdScalingSettings,
) {
    let current_amd = Rc::new(Cell::new(initial));
    let pending_method = Rc::new(PendingIntUpdate::default());
    let pending_gpu = Rc::new(PendingBoolUpdate::default());
    let pending_integer = Rc::new(PendingBoolUpdate::default());
    let pending_hdcp = Rc::new(PendingBoolUpdate::default());

    {
        let ui_weak = ui.as_weak();
        let current = current_amd.clone();
        let pending = pending_method.clone();
        ui.on_amd_scaling_method_changed(move |index| {
            if pending.consume(index) || detected_vendor != Some(ScalingVendor::Amd) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let Some(method) = AmdScalingMethod::from_ui_index(index) else {
                log::error!("UI 返回无效 AMD 缩放模式序号: {index}");
                return;
            };
            let previous = current.get();
            match scaling::set_primary_amd_scaling_method(method) {
                Ok(()) => {
                    current.set(AmdScalingSettings { method, ..previous });
                    let message = format_amd_scaling_method_updated(&ui, method);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => {
                    pending.mark(previous.method.ui_index());
                    ui.set_amd_scaling_method(previous.method.ui_index());
                    report_amd_scaling_update_error(&ui, &error);
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let current = current_amd.clone();
        let pending = pending_gpu.clone();
        let pending_method = pending_method.clone();
        let pending_integer = pending_integer.clone();
        let pending_hdcp = pending_hdcp.clone();
        ui.on_amd_gpu_scaling_changed(move |enabled| {
            if pending.consume(enabled) || detected_vendor != Some(ScalingVendor::Amd) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            match scaling::set_primary_amd_gpu_scaling(enabled) {
                Ok(settings) => {
                    current.set(settings);
                    sync_amd_scaling_settings_to_ui(
                        &ui,
                        settings,
                        &pending_method,
                        &pending,
                        &pending_integer,
                        &pending_hdcp,
                    );
                    let key = if enabled {
                        "monitor.amd_gpu_scaling_enabled"
                    } else {
                        "monitor.amd_gpu_scaling_disabled"
                    };
                    let message = t(&ui, key);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => {
                    match scaling::get_primary_amd_scaling_settings() {
                        Ok(actual) => {
                            current.set(actual);
                            sync_amd_scaling_settings_to_ui(
                                &ui,
                                actual,
                                &pending_method,
                                &pending,
                                &pending_integer,
                                &pending_hdcp,
                            );
                            ui.set_scaling_settings_available(true);
                            ui.set_scaling_settings_error("".into());
                        }
                        Err(refresh_error) => {
                            let message = format!("{refresh_error:#}");
                            log::warn!("AMD GPU 缩放写入失败后重新读取实际状态也失败: {message}");
                            ui.set_scaling_settings_available(false);
                            ui.set_scaling_settings_error(message.into());
                        }
                    }
                    report_amd_scaling_update_error(&ui, &error);
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let current = current_amd.clone();
        let pending = pending_integer.clone();
        ui.on_amd_integer_scaling_changed(move |enabled| {
            if pending.consume(enabled) || detected_vendor != Some(ScalingVendor::Amd) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let previous = current.get();
            match scaling::set_primary_amd_integer_scaling(enabled) {
                Ok(()) => {
                    current.set(AmdScalingSettings {
                        integer_scaling: enabled,
                        ..previous
                    });
                    let key = if enabled {
                        "monitor.amd_integer_scaling_enabled"
                    } else {
                        "monitor.amd_integer_scaling_disabled"
                    };
                    let message = t(&ui, key);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => {
                    pending.mark(previous.integer_scaling);
                    ui.set_amd_integer_scaling(previous.integer_scaling);
                    report_amd_scaling_update_error(&ui, &error);
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let current = current_amd.clone();
        let pending = pending_hdcp.clone();
        ui.on_amd_hdcp_changed(move |enabled| {
            if pending.consume(enabled) || detected_vendor != Some(ScalingVendor::Amd) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let previous = current.get();
            match scaling::set_primary_amd_hdcp(enabled) {
                Ok(restart_required) => {
                    current.set(AmdScalingSettings {
                        hdcp: enabled,
                        ..previous
                    });
                    let key = match (enabled, restart_required) {
                        (true, true) => "monitor.amd_hdcp_enabled_restart",
                        (false, true) => "monitor.amd_hdcp_disabled_restart",
                        (true, false) => "monitor.amd_hdcp_enabled",
                        (false, false) => "monitor.amd_hdcp_disabled",
                    };
                    let message = t(&ui, key);
                    push_log(&ui, &message);
                    set_status(&ui, &message, ToastKind::Success);
                }
                Err(error) => {
                    pending.mark(previous.hdcp);
                    ui.set_amd_hdcp(previous.hdcp);
                    report_amd_scaling_update_error(&ui, &error);
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_sync_amd_scaling_settings(move || {
            if detected_vendor != Some(ScalingVendor::Amd) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            match scaling::get_primary_amd_scaling_settings() {
                Ok(settings) => {
                    current_amd.set(settings);
                    sync_amd_scaling_settings_to_ui(
                        &ui,
                        settings,
                        &pending_method,
                        &pending_gpu,
                        &pending_integer,
                        &pending_hdcp,
                    );
                    ui.set_scaling_settings_available(true);
                    ui.set_scaling_settings_error("".into());
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    log::warn!("同步 AMD 显示缩放设置失败: {message}");
                    ui.set_scaling_settings_available(false);
                    ui.set_scaling_settings_error(message.into());
                }
            }
        });
    }
}

fn bind_general_settings_callbacks(
    ui: &AppWindow,
    saved: &Settings,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    {
        let ui_weak = ui.as_weak();
        let persisted_autostart = Rc::new(Cell::new((
            saved.launch_at_startup,
            saved.startup_minimized_to_tray,
        )));
        let pending_autostart = Rc::new(Cell::new(None));
        ui.on_persist_settings(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let current_autostart = (
                    ui.get_launch_at_startup(),
                    ui.get_startup_minimized_to_tray(),
                );
                if pending_autostart.get() == Some(current_autostart) {
                    pending_autostart.set(None);
                }
                persist_settings(&ui, &persisted_autostart, &pending_autostart);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let tray_state = tray_state.clone();
        ui.on_language_changed(move || {
            if let Some(ui) = ui_weak.upgrade() {
                sync_tray_text(&ui, &tray_state);
            }
        });
    }
    ui.on_ui_animations_changed(apply_ui_animation_preference);
    ui.on_open_url(move |url| {
        let u = url.to_string();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if let Err(e) = std::process::Command::new("cmd")
                .args(["/C", "start", "", &u])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                log::warn!("打开链接失败: {e}");
            }
        }
        #[cfg(not(windows))]
        let _ = u;
    });
    {
        let ui_weak = ui.as_weak();
        ui.on_convert_sens(move |t, conversion_index| {
            let ui = ui_weak.unwrap();
            let sanitized = sensitivity::sanitize_input(t.as_str());
            if sanitized != t.as_str() {
                ui.set_sens_input(sanitized.clone().into());
            }
            let out = sanitized
                .trim()
                .parse::<f64>()
                .ok()
                .zip(SensitivityConversion::from_index(conversion_index))
                .and_then(|(value, conversion)| {
                    sensitivity::format_result(sensitivity::convert(value, conversion))
                })
                .unwrap_or_else(|| "—".to_string());
            ui.set_sens_output(out.into());
        });
    }
}

fn set_performance_status(ui: &AppWindow, status: PerformanceStatus) {
    ui.set_performance_game_mode_active(status.game_mode_enabled);
    ui.set_performance_game_bar_disabled_active(status.game_bar_controller_disabled);
    ui.set_performance_capture_disabled_active(status.capture_disabled);
    ui.set_performance_power_plan_active(status.high_performance_power_plan);
    ui.set_performance_game_mode_selected(status.game_mode_enabled);
    ui.set_performance_game_bar_selected(status.game_bar_controller_disabled);
    ui.set_performance_capture_selected(status.capture_disabled);
    ui.set_performance_power_plan_selected(status.high_performance_power_plan);
    ui.set_performance_error("".into());
}

fn merge_performance_failure_state(
    ui: &AppWindow,
    error: anyhow::Error,
    refreshed: Option<anyhow::Result<PerformanceStatus>>,
) -> anyhow::Error {
    match refreshed {
        Some(Ok(status)) => {
            set_performance_status(ui, status);
            error
        }
        Some(Err(refresh_error)) => error.context(format!(
            "即时性能优化操作失败后重新读取系统状态也失败: {refresh_error:#}"
        )),
        None => error,
    }
}

fn report_performance_error(ui: &AppWindow, key: &str, error: anyhow::Error) {
    let message = tr(ui, key, [format!("{error:#}")]);
    ui.set_performance_error(message.clone().into());
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

fn format_nvidia_scaling_read_error(
    settings: &std::result::Result<NvidiaScalingSettings, anyhow::Error>,
    override_state: &std::result::Result<bool, anyhow::Error>,
) -> String {
    let settings = settings
        .as_ref()
        .err()
        .map(|error| format!("{error:#}"))
        .unwrap_or_else(|| "成功".to_string());
    let override_state = override_state
        .as_ref()
        .err()
        .map(|error| format!("{error:#}"))
        .unwrap_or_else(|| "成功".to_string());
    format!(
        "读取 NVIDIA 驱动缩放设置失败（模式/设备: {settings}；覆盖: {override_state}）。请按错误中的处理步骤修复驱动或控制面板组件，然后重新打开高级设置重试。"
    )
}

fn format_nvidia_scaling_updated(ui: &AppWindow, settings: NvidiaScalingSettings) -> String {
    let method_key = match settings.method {
        ScalingMethod::AspectRatio => "advanced.scaling_method_aspect_ratio",
        ScalingMethod::NoScaling => "advanced.scaling_method_no_scaling",
        ScalingMethod::Fullscreen => "advanced.scaling_method_fullscreen",
        ScalingMethod::IntegerScaling => "advanced.scaling_method_integer",
    };
    let device_key = match settings.device {
        ScalingDevice::Gpu => "advanced.scaling_device_gpu",
        ScalingDevice::Display => "advanced.scaling_device_display",
    };
    tr(
        ui,
        "monitor.scaling_settings_updated",
        [t(ui, method_key), t(ui, device_key)],
    )
}

fn format_amd_scaling_method_updated(ui: &AppWindow, method: AmdScalingMethod) -> String {
    let key = match method {
        AmdScalingMethod::PreserveAspectRatio => "advanced.amd_scaling_method_aspect_ratio",
        AmdScalingMethod::FullPanel => "advanced.amd_scaling_method_full_panel",
        AmdScalingMethod::Centered => "advanced.amd_scaling_method_centered",
    };
    tr(ui, "monitor.amd_scaling_method_updated", [t(ui, key)])
}

fn report_amd_scaling_update_error(ui: &AppWindow, error: &anyhow::Error) {
    let message = tr(
        ui,
        "monitor.amd_scaling_update_failed",
        [format!("{error:#}")],
    );
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

fn sync_amd_scaling_settings_to_ui(
    ui: &AppWindow,
    settings: AmdScalingSettings,
    pending_method: &PendingIntUpdate,
    pending_gpu: &PendingBoolUpdate,
    pending_integer: &PendingBoolUpdate,
    pending_hdcp: &PendingBoolUpdate,
) {
    let method = settings.method.ui_index();
    if method != ui.get_amd_scaling_method() {
        pending_method.mark(method);
        ui.set_amd_scaling_method(method);
    }
    if settings.gpu_scaling != ui.get_amd_gpu_scaling() {
        pending_gpu.mark(settings.gpu_scaling);
        ui.set_amd_gpu_scaling(settings.gpu_scaling);
    }
    if settings.integer_scaling != ui.get_amd_integer_scaling() {
        pending_integer.mark(settings.integer_scaling);
        ui.set_amd_integer_scaling(settings.integer_scaling);
    }
    if settings.hdcp != ui.get_amd_hdcp() {
        pending_hdcp.mark(settings.hdcp);
        ui.set_amd_hdcp(settings.hdcp);
    }
}

pub(crate) fn format_validation_failed(ui: &AppWindow, err: &anyhow::Error) -> String {
    let detail = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<SettingsValidationError>())
        .map(|validation| tr(ui, validation.i18n_key(), validation.i18n_args()))
        .unwrap_or_else(|| format!("{err:#}"));

    tr(ui, "runtime.validation_failed", [detail])
}

pub(crate) fn save_settings(ui: &AppWindow) {
    let s = match current_settings(ui) {
        Ok(settings) => settings,
        Err(e) => {
            log::error!("配置校验失败，未保存: {e:#}");
            return;
        }
    };
    if let Err(e) = s.save() {
        log::error!("{e:#}");
    }
}

fn persist_settings(
    ui: &AppWindow,
    persisted_autostart: &Cell<(bool, bool)>,
    pending_autostart: &Cell<Option<(bool, bool)>>,
) {
    let s = match current_settings(ui) {
        Ok(settings) => settings,
        Err(e) => {
            log::error!("配置校验失败，未保存: {e:#}");
            return;
        }
    };

    let next_autostart = (s.launch_at_startup, s.startup_minimized_to_tray);
    let previous_autostart = persisted_autostart.get();
    let autostart_changed = next_autostart != previous_autostart;

    if autostart_changed {
        if let Err(error) = autostart::synchronize(next_autostart.0, next_autostart.1) {
            let rollback = autostart::synchronize(previous_autostart.0, previous_autostart.1)
                .err()
                .map(|rollback| format!("；恢复此前 Windows 登录任务也失败: {rollback:#}"))
                .unwrap_or_default();
            restore_autostart_controls(ui, previous_autostart, pending_autostart);
            report_autostart_error(ui, &anyhow::anyhow!("{error:#}{rollback}"));
            return;
        }
    }

    if let Err(error) = s.save() {
        if autostart_changed {
            let rollback = autostart::synchronize(previous_autostart.0, previous_autostart.1)
                .err()
                .map(|rollback| format!("；恢复此前 Windows 登录任务也失败: {rollback:#}"))
                .unwrap_or_default();
            restore_autostart_controls(ui, previous_autostart, pending_autostart);
            report_autostart_error(
                ui,
                &anyhow::anyhow!("保存开机自启动设置失败: {error:#}{rollback}"),
            );
        } else {
            log::error!("保存设置失败: {error:#}");
        }
        return;
    }
    persisted_autostart.set(next_autostart);
}

fn restore_autostart_controls(
    ui: &AppWindow,
    previous: (bool, bool),
    pending_autostart: &Cell<Option<(bool, bool)>>,
) {
    pending_autostart.set(Some(previous));
    if ui.get_launch_at_startup() != previous.0 {
        ui.set_launch_at_startup(previous.0);
    }
    if ui.get_startup_minimized_to_tray() != previous.1 {
        ui.set_startup_minimized_to_tray(previous.1);
    }
}

pub(crate) fn report_autostart_error(ui: &AppWindow, error: &anyhow::Error) {
    let message = tr(ui, "runtime.autostart_sync_failed", [format!("{error:#}")]);
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

pub(crate) fn current_settings(ui: &AppWindow) -> anyhow::Result<Settings> {
    let settings = Settings {
        schema_version: vs::settings::SETTINGS_SCHEMA_VERSION,
        config_root_cn: ui.get_config_root_cn().to_string(),
        config_root_intl: ui.get_config_root_intl().to_string(),
        config_region: ui.get_config_region(),
        monitor_auto_target_mode_id: ui.get_monitor_auto_target_mode_id().to_string(),
        monitor_auto_guide_delay_ms: ui.get_monitor_auto_guide_delay_ms() as u32,
        monitor_auto_modify_cfg: ui.get_monitor_auto_modify_cfg(),
        monitor_auto_window_mode: ui.get_monitor_auto_window_mode(),
        monitor_auto_fill: ui.get_monitor_auto_fill(),
        auto_mode: ui.get_auto_mode(),
        mode: ui.get_mode(),
        show_log: ui.get_show_log(),
        dark_mode: ui.get_dark_mode(),
        ui_animations: ui.get_ui_animations(),
        language: ui.get_language(),
        launch_at_startup: ui.get_launch_at_startup(),
        startup_minimized_to_tray: ui.get_startup_minimized_to_tray(),
        close_to_tray: ui.get_close_to_tray(),
        notify_enabled: ui.get_notify_enabled(),
        notify_position: ui.get_notify_position(),
        notify_duration_secs: ui.get_notify_duration_secs() as u32,
        poll_interval_ms: ui.get_poll_interval_ms() as u32,
        scaling_method: ui.get_scaling_method(),
        scaling_device: ui.get_scaling_device(),
        scaling_override: ui.get_scaling_override(),
        amd_scaling_method: ui.get_amd_scaling_method(),
        amd_gpu_scaling: ui.get_amd_gpu_scaling(),
        amd_integer_scaling: ui.get_amd_integer_scaling(),
        amd_hdcp: ui.get_amd_hdcp(),
        disclaimer_seen: ui.get_disclaimer_seen(),
        window_width: ui.get_window_width().clamp(400, 3840) as u32,
        window_height: ui.get_window_height().clamp(392, 2160) as u32,
    };
    settings.validate()?;
    Ok(settings)
}
