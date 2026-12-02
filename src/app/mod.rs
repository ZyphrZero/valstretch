//! ValStretch 桌面端应用编排：启动调度、共享运行时槽位、状态/日志工具与子面板装配。

mod auto_bridge;
mod driver_panel;
mod hotkeys;
mod settings_panel;
mod startup;
#[cfg(test)]
mod tests;
mod toast;
mod tray;
mod window;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use slint::{ComponentHandle, Model};

use vs::autostart;
use vs::i18n::{self, Language};
use vs::monitor_disable_auto::MonitorDisableAuto;
use vs::monitor_disable_route::ActiveMonitorDisableRoute;
use vs::runtime_log::{self, RuntimeLogBuffer, RuntimeLogEntry, UI_MIRROR_TARGET};

use crate::{AppWindow, ToastKind, ToastWindow};

use auto_bridge::{set_auto_mode, AutoModeRuntime};
use driver_panel::{initialize_driver_modes_at_startup, start_monitor_panel_polling};
use hotkeys::DriverHotkeyRuntime;
use settings_panel::{apply_initial_settings, report_autostart_error};
#[cfg(windows)]
use startup::{dispatch_cli_helper, is_elevated_restart, SingleInstance, SingleInstanceAcquire};
use startup::{
    load_hotkeys_with_recovery, load_settings_with_recovery,
    recover_pending_transactions_at_startup,
};
use tray::{hide_to_tray, initialize_tray, TrayState};
use window::{
    configure_initial_geometry_and_native_hooks, configure_slint_backend,
    initialize_window_metadata, register_fonts_and_select_icon_font,
};

pub(crate) use startup::report_startup_error;

const MAX_LOG_CHARS: usize = 8 * 1024;

pub(crate) type AutoMonitorSlot = Rc<RefCell<Option<MonitorDisableAuto>>>;
pub(crate) type ManualMonitorSlot = Arc<Mutex<Option<ActiveMonitorDisableRoute>>>;

pub(crate) fn lock_manual_monitor_slot(
    slot: &ManualMonitorSlot,
) -> MutexGuard<'_, Option<ActiveMonitorDisableRoute>> {
    slot.lock()
        .expect("手动 Monitor 事务锁损坏（持锁线程 panic）")
}

/// 持有全部后台 Monitor 事务槽位与托盘句柄，退出或提前返回时由 RAII 守卫统一停止和恢复。
pub(crate) struct AppRuntime {
    pub(crate) monitor_slot: AutoMonitorSlot,
    pub(crate) monitor_disable_slot: ManualMonitorSlot,
    pub(crate) tray_state: Rc<RefCell<Option<TrayState>>>,
}

impl AppRuntime {
    pub(crate) fn new() -> Self {
        Self {
            monitor_slot: Rc::new(RefCell::new(None)),
            monitor_disable_slot: Arc::new(Mutex::new(None)),
            tray_state: Rc::new(RefCell::new(None)),
        }
    }

    pub(crate) fn shutdown(&self) {
        tray::cleanup_runtime(
            &self.monitor_slot,
            &self.monitor_disable_slot,
            &self.tray_state,
        );
    }
}

impl Drop for AppRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Slint 的 `changed` 回调会延后触发；用于标记程序化写入值，避免将其误判为用户交互。
pub(crate) struct PendingValueUpdate<T: Copy>(Cell<Option<T>>);

impl<T: Copy> Default for PendingValueUpdate<T> {
    fn default() -> Self {
        Self(Cell::new(None))
    }
}

impl<T: Copy + PartialEq> PendingValueUpdate<T> {
    pub(crate) fn mark(&self, value: T) {
        self.0.set(Some(value));
    }

    pub(crate) fn consume(&self, value: T) -> bool {
        if self.0.get() != Some(value) {
            return false;
        }
        self.0.set(None);
        true
    }
}

pub(crate) type PendingBoolUpdate = PendingValueUpdate<bool>;
pub(crate) type PendingIntUpdate = PendingValueUpdate<i32>;

pub(crate) fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let elevated_restart = is_elevated_restart();
    #[cfg(windows)]
    if dispatch_cli_helper()? {
        return Ok(());
    }

    #[cfg(windows)]
    let mut single_instance = match SingleInstance::acquire(elevated_restart)? {
        SingleInstanceAcquire::Primary(instance) => instance,
        SingleInstanceAcquire::AlreadyRunning => return Ok(()),
    };

    // 默认日志级别 info；同时过滤 icu_provider 的 CJK 换行分词警告。
    let runtime_logs = runtime_log::init("info,icu_provider=off")?;
    if let Err(error) = vs::diagnostics::init("application") {
        log::error!(
            "自动诊断初始化失败: {error:#}。请检查应用数据目录的权限和磁盘空间，处理后重启 ValStretch 重试"
        );
    }
    vs::diagnostics::checkpoint("startup", false);

    let mut saved = load_settings_with_recovery()?;

    configure_slint_backend()?;
    let silent_start = std::env::args().skip(1).any(|arg| arg == "/silent");
    let icon_font = register_fonts_and_select_icon_font();

    let ui = AppWindow::new()?;
    ui.on_translate(|language, key, args| {
        let args = args.iter().collect::<Vec<_>>();
        i18n::tr(Language::from_index(language), key.as_str(), &args).into()
    });
    ui.set_translations_ready(true);

    let toast_window = ToastWindow::new()?;
    initialize_window_metadata(&ui, &toast_window, icon_font);

    let initial_scaling = apply_initial_settings(&ui, &toast_window, &mut saved);

    let app_runtime = AppRuntime::new();
    let monitor_slot = app_runtime.monitor_slot.clone();
    let monitor_disable_slot = app_runtime.monitor_disable_slot.clone();
    let tray_state = app_runtime.tray_state.clone();
    ui.set_monitor_route_active(false);

    let driver_hotkey_state = Rc::new(RefCell::new(DriverHotkeyRuntime {
        store: load_hotkeys_with_recovery(saved.language)?,
        catalog_mode_ids: Vec::new(),
        captured: None,
    }));

    let recovery = recover_pending_transactions_at_startup(&ui, saved.auto_mode);
    let startup_auto_mode = recovery.auto_mode;
    let startup_relaunch_requested = recovery.relaunch_requested;

    push_log(&ui, &t(&ui, "runtime.app_started"));
    drain_runtime_logs(&ui, &runtime_logs);
    let _runtime_log_timer = start_runtime_log_timer(&ui, runtime_logs);

    settings_panel::bind_callbacks(&ui, &saved, initial_scaling, &tray_state);
    driver_panel::bind_callbacks(&ui, &monitor_slot, &monitor_disable_slot, &tray_state);
    hotkeys::bind_callbacks(&ui, &driver_hotkey_state, &tray_state);
    auto_bridge::bind_callbacks(
        &ui,
        &monitor_slot,
        &monitor_disable_slot,
        &driver_hotkey_state,
        &tray_state,
    );
    toast::bind_callbacks(&ui, &toast_window);
    window::bind_callbacks(
        &ui,
        &toast_window,
        &monitor_slot,
        &monitor_disable_slot,
        &driver_hotkey_state,
        &tray_state,
    );

    configure_initial_geometry_and_native_hooks(&ui, &saved);

    if !startup_relaunch_requested {
        initialize_tray(
            &ui,
            tray_state.clone(),
            monitor_slot.clone(),
            monitor_disable_slot.clone(),
        )?;
        #[cfg(windows)]
        if let Err(e) =
            autostart::synchronize(saved.launch_at_startup, saved.startup_minimized_to_tray)
        {
            report_autostart_error(&ui, &e);
        }
    }

    let start_hidden_to_tray =
        !startup_relaunch_requested && silent_start && saved.startup_minimized_to_tray;
    if start_hidden_to_tray {
        hide_to_tray(&ui);
    }
    if !startup_relaunch_requested && !start_hidden_to_tray {
        ui.show()?;
    }

    #[cfg(windows)]
    if !startup_relaunch_requested {
        single_instance.listen_for_show_requests(&ui);
    }

    if startup_relaunch_requested {
        // 提权子进程正在等待单实例锁；进入事件循环后立即有序退出以释放资源。
        slint::Timer::single_shot(Duration::from_millis(0), || {
            let _ = slint::quit_event_loop();
        });
    }

    if startup_auto_mode && !startup_relaunch_requested {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_startup_driver_modes_ready(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if !ui.get_auto_mode() {
                return;
            }
            set_auto_mode(
                &ui,
                AutoModeRuntime {
                    monitor_slot: &monitor_slot,
                    monitor_disable_slot: &monitor_disable_slot,
                    driver_hotkey_state: &driver_hotkey_state,
                    tray_state: &tray_state,
                },
                true,
                false,
            );
        });
    }
    if !startup_relaunch_requested {
        let ui_weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(0), move || {
            if let Some(ui) = ui_weak.upgrade() {
                initialize_driver_modes_at_startup(&ui);
            }
        });
    }

    let _monitor_status_timer = start_monitor_panel_polling(&ui);

    // 托盘常驻隐藏主窗口后仍需保持事件循环运行以响应托盘菜单和全局快捷键。
    let event_loop_result = slint::run_event_loop_until_quit();
    app_runtime.shutdown();
    event_loop_result?;

    Ok(())
}

pub(crate) fn ui_language(ui: &AppWindow) -> Language {
    Language::from_index(ui.get_language())
}

pub(crate) fn t(ui: &AppWindow, key: &str) -> String {
    i18n::t(ui_language(ui), key)
}

pub(crate) fn tr<I, S>(ui: &AppWindow, key: &str, args: I) -> String
where
    I: IntoIterator<Item = S>,
    S: ToString,
{
    let args = args
        .into_iter()
        .map(|arg| arg.to_string())
        .collect::<Vec<_>>();
    i18n::tr(ui_language(ui), key, &args)
}

pub(crate) fn format_error_line(ui: &AppWindow, msg: &str) -> String {
    tr(ui, "runtime.error_prefix", [msg])
}

#[cfg(windows)]
pub(crate) fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 在通知开启时显式弹出屏幕通知。
pub(crate) fn set_status(ui: &AppWindow, text: &str, kind: ToastKind) {
    if ui.get_notify_enabled() {
        ui.invoke_show_toast(text.into(), kind);
    }
}

pub(crate) fn set_status_for_toggle(ui: &AppWindow, text: &str, kind: ToastKind, notify: bool) {
    if notify {
        set_status(ui, text, kind);
    }
}

fn truncate_to_char_boundary(text: &mut String, max_len: usize) {
    if text.len() <= max_len {
        return;
    }

    let mut len = max_len;
    while len > 0 && !text.is_char_boundary(len) {
        len -= 1;
    }
    text.truncate(len);
}

fn append_runtime_log(ui: &AppWindow, entry: &RuntimeLogEntry) {
    let line = format_runtime_log_line(entry);
    let current = ui.get_log_text().to_string();
    let mut next = String::with_capacity((line.len() + current.len()).min(MAX_LOG_CHARS));
    next.push_str(&line);
    next.push_str(&current);
    truncate_to_char_boundary(&mut next, MAX_LOG_CHARS);
    ui.set_log_text(next.into());
}

pub(crate) fn format_runtime_log_line(entry: &RuntimeLogEntry) -> String {
    let level = match entry.level {
        log::Level::Error => " [ERROR]",
        log::Level::Warn => " [WARN]",
        log::Level::Info => "",
        log::Level::Debug => " [DEBUG]",
        log::Level::Trace => " [TRACE]",
    };
    format!("[{}]{} {}\n", entry.timestamp, level, entry.message)
}

fn drain_runtime_logs(ui: &AppWindow, runtime_logs: &RuntimeLogBuffer) {
    for entry in runtime_logs.drain() {
        append_runtime_log(ui, &entry);
    }
}

fn start_runtime_log_timer(ui: &AppWindow, runtime_logs: RuntimeLogBuffer) -> slint::Timer {
    let timer = slint::Timer::default();
    let ui_weak = ui.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            if let Some(ui) = ui_weak.upgrade() {
                drain_runtime_logs(&ui, &runtime_logs);
            }
        },
    );
    timer
}

pub(crate) fn push_log(ui: &AppWindow, msg: &str) {
    log::info!(target: UI_MIRROR_TARGET, "{msg}");
    append_runtime_log(
        ui,
        &RuntimeLogEntry {
            timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            level: log::Level::Info,
            message: msg.to_string(),
        },
    );
}
