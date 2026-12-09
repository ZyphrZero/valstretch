//! 启动流程：辅助子进程分发、单实例锁、配置/快捷键启动期恢复、提权确认与待恢复事务处理。

use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use slint::ComponentHandle;

use vs::driver_mode_hotkeys::{self, DriverModeHotkeys};
use vs::i18n::{self, Language};
use vs::settings::Settings;
use vs::{
    app_paths, atomic_file, elevation, monitor_device, monitor_disable_auto, monitor_disable_route,
};

use crate::{AppWindow, ToastKind};

use super::tray::show_from_tray;
#[cfg(windows)]
use super::wide_null;
use super::window::{run_folder_picker_helper, PICK_FOLDER_HELPER_ARG};
use super::{format_error_line, push_log, set_status, t, tr, ui_language};

#[cfg(windows)]
const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\ValStretch.SingleInstance.Mutex";
#[cfg(windows)]
const SINGLE_INSTANCE_SHOW_EVENT_NAME: &str = "Local\\ValStretch.ShowMainWindow.Event";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MonitorElevationDecision {
    Ready,
    Declined,
    Relaunched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimeElevationCheck {
    Ready,
    Prompting,
}

static ELEVATION_PROMPT_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

type RuntimeElevationHandler =
    Box<dyn FnOnce(&AppWindow, anyhow::Result<MonitorElevationDecision>)>;

thread_local! {
    static RUNTIME_ELEVATION_HANDLER: RefCell<Option<RuntimeElevationHandler>> =
        const { RefCell::new(None) };
}

pub(crate) struct ElevationPromptGuard;

impl ElevationPromptGuard {
    pub(crate) fn try_acquire() -> Option<Self> {
        ELEVATION_PROMPT_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for ElevationPromptGuard {
    fn drop(&mut self) {
        ELEVATION_PROMPT_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct StartupRecoveryOutcome {
    pub(crate) auto_mode: bool,
    pub(crate) relaunch_requested: bool,
}

/// 若本次启动携带内部 helper / 看门狗 / 诊断导出参数，则直接执行并返回 `Ok(true)`。
#[cfg(windows)]
pub(crate) fn dispatch_cli_helper() -> Result<bool, Box<dyn std::error::Error>> {
    let mut args = std::env::args_os();
    let _exe = args.next();
    match args.next() {
        Some(arg) if arg == OsStr::new("--export-diagnostics") => {
            let path = args.next().map(PathBuf::from).ok_or(
                "缺少诊断报告目标路径；请使用 valstretch.exe --export-diagnostics C:\\可写目录\\report.zip 重试",
            )?;
            if args.next().is_some() {
                return Err("诊断导出只接受一个目标路径；路径含空格时请加双引号后重试".into());
            }
            let report = vs::diagnostics::export_report(&path)?;
            println!(
                "{} ({} collection notices)",
                report.path.display(),
                report.warnings
            );
            Ok(true)
        }
        Some(arg) if arg == OsStr::new(PICK_FOLDER_HELPER_ARG) => {
            run_folder_picker_helper(args.next())?;
            Ok(true)
        }
        Some(arg) if arg == OsStr::new(monitor_disable_route::WATCHDOG_HELPER_ARG) => {
            let parent_pid = args
                .next()
                .and_then(|value| value.to_string_lossy().parse::<u32>().ok())
                .ok_or("Monitor 看门狗缺少有效的父进程 PID")?;
            let transaction_id = args
                .next()
                .map(|value| value.to_string_lossy().into_owned())
                .filter(|value| !value.is_empty())
                .ok_or("Monitor 看门狗缺少事务 ID")?;
            monitor_disable_route::run_recovery_watchdog(parent_pid, &transaction_id)?;
            Ok(true)
        }
        Some(arg) if arg == OsStr::new(monitor_disable_auto::WATCHDOG_HELPER_ARG) => {
            let parent_pid = args
                .next()
                .and_then(|value| value.to_string_lossy().parse::<u32>().ok())
                .ok_or("Monitor 自动看门狗缺少有效的父进程 PID")?;
            let transaction_id = args
                .next()
                .map(|value| value.to_string_lossy().into_owned())
                .filter(|value| !value.is_empty())
                .ok_or("Monitor 自动看门狗缺少事务 ID")?;
            monitor_disable_auto::run_recovery_watchdog(parent_pid, &transaction_id)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(windows)]
pub(crate) fn is_elevated_restart() -> bool {
    std::env::args_os().any(|arg| arg == OsStr::new(elevation::ELEVATED_RESTART_ARG))
}

#[cfg(windows)]
pub(crate) struct SingleInstance {
    mutex: windows::Win32::Foundation::HANDLE,
    show_event: windows::Win32::Foundation::HANDLE,
    _show_timer: Option<slint::Timer>,
}

#[cfg(windows)]
pub(crate) enum SingleInstanceAcquire {
    Primary(SingleInstance),
    AlreadyRunning,
}

#[cfg(windows)]
impl SingleInstance {
    pub(crate) fn acquire(wait_for_release: bool) -> anyhow::Result<SingleInstanceAcquire> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{
            CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS,
        };
        use windows::Win32::System::Threading::{CreateEventW, CreateMutexW, SetEvent};
        use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

        let started = std::time::Instant::now();
        loop {
            let event_name = wide_null(SINGLE_INSTANCE_SHOW_EVENT_NAME);
            let show_event = unsafe {
                CreateEventW(None, false, false, PCWSTR(event_name.as_ptr()))
                    .context("创建单实例唤醒事件失败")?
            };

            let mutex_name = wide_null(SINGLE_INSTANCE_MUTEX_NAME);
            unsafe {
                SetLastError(ERROR_SUCCESS);
            }
            let mutex = match unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) } {
                Ok(handle) => handle,
                Err(e) => {
                    unsafe {
                        let _ = CloseHandle(show_event);
                    }
                    return Err(e).context("创建单实例互斥量失败");
                }
            };

            if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                return Ok(SingleInstanceAcquire::Primary(Self {
                    mutex,
                    show_event,
                    _show_timer: None,
                }));
            }

            if wait_for_release {
                unsafe {
                    let _ = CloseHandle(mutex);
                    let _ = CloseHandle(show_event);
                }
                if started.elapsed() >= Duration::from_secs(10) {
                    anyhow::bail!(
                        "等待原 ValStretch 实例退出超过 10 秒，管理员实例无法取得单实例锁。请关闭仍在运行的 ValStretch 后重试"
                    );
                }
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }

            // 普通启动只唤醒已有实例；管理员重启参数才等待旧实例释放锁。
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            let signal_result = unsafe { SetEvent(show_event) };
            unsafe {
                let _ = CloseHandle(mutex);
                let _ = CloseHandle(show_event);
            }
            signal_result.context("通知已有实例显示窗口失败")?;
            return Ok(SingleInstanceAcquire::AlreadyRunning);
        }
    }

    pub(crate) fn listen_for_show_requests(&mut self, ui: &AppWindow) {
        use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::WaitForSingleObject;

        let show_event = self.show_event;
        let ui_weak = ui.as_weak();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || loop {
                let result = unsafe { WaitForSingleObject(show_event, 0) };
                if result == WAIT_OBJECT_0 {
                    if let Some(ui) = ui_weak.upgrade() {
                        show_from_tray(&ui);
                    }
                } else if result == WAIT_TIMEOUT {
                    break;
                } else if result == WAIT_FAILED {
                    log::warn!(
                        "等待单实例唤醒事件失败: {}",
                        windows::core::Error::from_thread()
                    );
                    break;
                } else {
                    log::warn!("等待单实例唤醒事件返回未知状态: {:?}", result);
                    break;
                }
            },
        );
        self._show_timer = Some(timer);
    }
}

#[cfg(windows)]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::ReleaseMutex;

        let _ = self._show_timer.take();
        unsafe {
            let _ = ReleaseMutex(self.mutex);
            let _ = CloseHandle(self.mutex);
            let _ = CloseHandle(self.show_event);
        }
    }
}

pub(crate) fn load_settings_with_recovery() -> anyhow::Result<Settings> {
    let path = app_paths::settings_path()?;
    match Settings::load_from_path(&path) {
        Ok(settings) => Ok(settings),
        Err(error) if path.is_file() => {
            let language = Language::from_index(Settings::default().language);
            let quarantined =
                confirm_and_quarantine_startup_file(language, "settings.json", &path, &error)?;
            let settings = Settings::default();
            settings.save_to_path(&path).with_context(|| {
                format!(
                    "已隔离无效设置，但创建全新设置失败。诊断副本: {}",
                    quarantined.display()
                )
            })?;
            log::warn!(
                "无效设置已隔离，已创建全新设置: {} -> {}",
                path.display(),
                quarantined.display()
            );
            Ok(settings)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn load_hotkeys_with_recovery(language_index: i32) -> anyhow::Result<DriverModeHotkeys> {
    let path = driver_mode_hotkeys::driver_mode_hotkeys_path()?;
    match driver_mode_hotkeys::load_from_path(&path) {
        Ok(hotkeys) => Ok(hotkeys),
        Err(error) if path.is_file() => {
            let quarantined = confirm_and_quarantine_startup_file(
                Language::from_index(language_index),
                "driver-mode-hotkeys.json",
                &path,
                &error,
            )?;
            let hotkeys = DriverModeHotkeys::default();
            driver_mode_hotkeys::save_to_path(&path, &hotkeys).with_context(|| {
                format!(
                    "已隔离无效快捷键文件，但创建全新快捷键文件失败。诊断副本: {}",
                    quarantined.display()
                )
            })?;
            log::warn!(
                "无效快捷键文件已隔离，已创建全新文件: {} -> {}",
                path.display(),
                quarantined.display()
            );
            Ok(hotkeys)
        }
        Err(error) => Err(error),
    }
}

fn confirm_and_quarantine_startup_file(
    language: Language,
    data_name: &str,
    path: &std::path::Path,
    error: &anyhow::Error,
) -> anyhow::Result<PathBuf> {
    let prompt = i18n::tr(
        language,
        "startup.invalid_data_prompt",
        &[
            data_name.to_string(),
            path.display().to_string(),
            format!("{error:#}"),
        ],
    );
    if !confirm_startup_reset(language, &prompt) {
        anyhow::bail!(
            "用户取消重置无效启动数据，原文件保持不变: {}。请修复该文件后重新启动 ValStretch",
            path.display()
        );
    }
    atomic_file::quarantine(path).with_context(|| {
        format!(
            "用户已确认重置，但隔离无效启动数据失败: {}。请检查文件权限后重新启动 ValStretch",
            path.display()
        )
    })
}

#[cfg(windows)]
fn confirm_startup_reset(language: Language, prompt: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_TASKMODAL, MB_YESNO,
    };

    let title = wide_null(&i18n::t(language, "startup.invalid_data_title"));
    let prompt = wide_null(prompt);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(prompt.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO | MB_ICONERROR | MB_DEFBUTTON2 | MB_TASKMODAL,
        ) == IDYES
    }
}

#[cfg(not(windows))]
fn confirm_startup_reset(_language: Language, _prompt: &str) -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn report_startup_error(error: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_TASKMODAL};

    let language = Language::from_index(Settings::default().language);
    let title = wide_null(&i18n::t(language, "startup.fatal_title"));
    let message = wide_null(&i18n::tr(
        language,
        "startup.fatal_message",
        &[error.to_string()],
    ));
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR | MB_TASKMODAL,
        );
    }
}

#[cfg(not(windows))]
pub(crate) fn report_startup_error(error: &str) {
    eprintln!("ValStretch 启动失败: {error}");
}

/// 在启动期（事件循环尚未运行前）同步确认管理员权限。
pub(crate) fn request_monitor_elevation(
    language: Language,
    purpose: elevation::ElevationPurpose,
) -> anyhow::Result<MonitorElevationDecision> {
    if monitor_device::process_is_elevated()? {
        return Ok(MonitorElevationDecision::Ready);
    }
    prompt_for_monitor_elevation(language, purpose)
}

fn prompt_for_monitor_elevation(
    language: Language,
    purpose: elevation::ElevationPurpose,
) -> anyhow::Result<MonitorElevationDecision> {
    Ok(match elevation::prompt_and_relaunch(language, purpose)? {
        elevation::RelaunchOutcome::Declined => MonitorElevationDecision::Declined,
        elevation::RelaunchOutcome::Launched => MonitorElevationDecision::Relaunched,
    })
}

/// 在 GUI 事件循环运行期间按需确认管理员权限。
///
/// 已具备管理员权限时立即返回 `Ready`；否则在后台线程弹出确认框并执行 `runas`，
/// 避免在 winit 事件回调中进入 `MessageBoxW` 嵌套消息循环引发 `WM_PAINT` 活锁卡死。
pub(crate) fn request_monitor_elevation_async<F>(
    ui: &AppWindow,
    purpose: elevation::ElevationPurpose,
    on_result: F,
) -> anyhow::Result<RuntimeElevationCheck>
where
    F: FnOnce(&AppWindow, anyhow::Result<MonitorElevationDecision>) + 'static,
{
    if monitor_device::process_is_elevated()? {
        return Ok(RuntimeElevationCheck::Ready);
    }
    let Some(guard) = ElevationPromptGuard::try_acquire() else {
        return Ok(RuntimeElevationCheck::Prompting);
    };
    RUNTIME_ELEVATION_HANDLER.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(on_result));
    });
    let language = ui_language(ui);
    let weak = ui.as_weak();
    if let Err(error) = std::thread::Builder::new()
        .name("valstretch-elevation".to_string())
        .spawn(move || {
            let outcome = prompt_for_monitor_elevation(language, purpose);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let _guard = guard;
                let handler = RUNTIME_ELEVATION_HANDLER.with(|slot| slot.borrow_mut().take());
                if let Some(handler) = handler {
                    handler(&ui, outcome);
                }
            });
        })
    {
        clear_pending_elevation_handler();
        return Err(error).context("启动管理员提权确认线程失败");
    }
    Ok(RuntimeElevationCheck::Prompting)
}

pub(crate) fn clear_pending_elevation_handler() {
    RUNTIME_ELEVATION_HANDLER.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
}

pub(crate) fn report_elevation_declined(ui: &AppWindow) {
    let message = t(ui, "elevation.declined_message");
    push_log(ui, &message);
    set_status(ui, &message, ToastKind::Warning);
}

/// 启动期先严格解析自动/手动残留 journal，仅在确认存在待恢复事务时才按需申请管理员权限。
pub(crate) fn recover_pending_transactions_at_startup(
    ui: &AppWindow,
    initial_auto_mode: bool,
) -> StartupRecoveryOutcome {
    let mut outcome = StartupRecoveryOutcome {
        auto_mode: initial_auto_mode,
        relaunch_requested: false,
    };

    recover_one_pending_journal(
        ui,
        &mut outcome,
        monitor_disable_auto::load_pending_journal().map(|j| j.is_some()),
        monitor_disable_auto::restore_pending_transaction,
        "runtime.monitor_auto_pending_restored",
        "runtime.monitor_auto_pending_restore_failed",
    );

    if !outcome.relaunch_requested {
        recover_one_pending_journal(
            ui,
            &mut outcome,
            monitor_disable_route::load_pending_journal().map(|j| j.is_some()),
            monitor_disable_route::restore_pending_transaction,
            "runtime.monitor_route_pending_restored",
            "runtime.monitor_route_pending_restore_failed",
        );
    }

    outcome
}

fn recover_one_pending_journal(
    ui: &AppWindow,
    outcome: &mut StartupRecoveryOutcome,
    has_pending: anyhow::Result<bool>,
    restore_fn: fn() -> anyhow::Result<bool>,
    restored_key: &str,
    failed_key: &str,
) {
    match has_pending {
        Ok(false) => {}
        Ok(true) => match request_monitor_elevation(
            ui_language(ui),
            elevation::ElevationPurpose::PendingMonitorRecovery,
        ) {
            Ok(MonitorElevationDecision::Ready) => match restore_fn() {
                Ok(true) => push_log(ui, &t(ui, restored_key)),
                Ok(false) => {}
                Err(error) => {
                    push_log(ui, &tr(ui, failed_key, [format!("{error:#}")]));
                }
            },
            Ok(MonitorElevationDecision::Declined) => {
                outcome.auto_mode = false;
                ui.set_auto_mode(false);
                report_elevation_declined(ui);
            }
            Ok(MonitorElevationDecision::Relaunched) => {
                outcome.relaunch_requested = true;
                outcome.auto_mode = false;
                ui.set_auto_mode(false);
            }
            Err(error) => {
                outcome.auto_mode = false;
                ui.set_auto_mode(false);
                let message = tr(
                    ui,
                    failed_key,
                    [format!(
                        "检查管理员权限或启动管理员实例失败: {error:#}。journal 已保留，请按错误提示处理后重新启动 ValStretch"
                    )],
                );
                push_log(ui, &format_error_line(ui, &message));
            }
        },
        Err(error) => {
            let message = tr(ui, failed_key, [format!("{error:#}")]);
            push_log(ui, &format_error_line(ui, &message));
        }
    }
}
