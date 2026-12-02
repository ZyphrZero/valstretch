// 发布版（Windows）不弹出控制台窗口。
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};
#[cfg(windows)]
mod tray_win;
#[cfg(windows)]
use tray_win::{TrayEvent, TrayItem, WinTray};

use vs::config::{self, ResolutionConfig};
use vs::display;
use vs::driver_mode_hotkeys::{
    self, DriverModeHotkeyBinding, DriverModeHotkeys, HotkeyKey, HotkeyModifiers,
};
use vs::driver_modes::{self, CustomModeRequest, DriverModeCatalog};
use vs::i18n::{self, Language};
use vs::legacy_route_recovery;
use vs::manual_display_state;
use vs::monitor::{Monitor, MonitorConfig, MonitorEvent};
use vs::monitor_device;
use vs::monitor_disable_auto::{
    self, MonitorDisableAuto, MonitorDisableAutoConfig, MonitorDisableAutoEvent,
    MonitorDisableAutoPhase,
};
use vs::monitor_disable_route;
use vs::performance::{self, PerformanceOption, PerformanceStatus};
use vs::runtime_log::{self, RuntimeLogBuffer, RuntimeLogEntry, UI_MIRROR_TARGET};
use vs::scaling::{
    self, AmdScalingMethod, AmdScalingSettings, NvidiaScalingSettings, ScalingDevice,
    ScalingMethod, ScalingReport, ScalingVendor,
};
use vs::sensitivity::{self, SensitivityConversion};
use vs::settings::{Settings, SettingsValidationError};
use vs::{app_paths, atomic_file, autostart, elevation};

slint::include_modules!();

mod app_controller;
mod app_runtime;
mod slint_adapter;

use app_controller::AppController;
use app_runtime::{lock_manual_monitor_slot, AppRuntime, AutoMonitorHandle, ManualMonitorSlot};
use slint_adapter::SlintAdapter;

const MAX_LOG_CHARS: usize = 8 * 1024;
const MAIN_WINDOW_WIDTH: f32 = 400.0;
const TOAST_WIDTH: f32 = 420.0;
const TOAST_HEIGHT: f32 = 76.0;
const TOAST_MARGIN: f32 = 24.0;
static MONITOR_STATUS_REFRESHING: AtomicBool = AtomicBool::new(false);
const TOAST_TIMEOUT_TICK: Duration = Duration::from_millis(50);
const THEME_CROSSFADE_DURATION: Duration = Duration::from_millis(160);
const THEME_CROSSFADE_FRAME: Duration = Duration::from_millis(8);
const PICK_FOLDER_HELPER_ARG: &str = "--valstretch-internal-pick-folder";
const FLUENT_ICON_FONT: &str = "Segoe Fluent Icons";
const MDL2_ICON_FONT: &str = "Segoe MDL2 Assets";

fn select_icon_font(has_fluent: bool, has_mdl2: bool) -> Option<&'static str> {
    if has_fluent {
        Some(FLUENT_ICON_FONT)
    } else if has_mdl2 {
        Some(MDL2_ICON_FONT)
    } else {
        None
    }
}

#[cfg(test)]
mod ui_compatibility_tests {
    use super::select_icon_font;

    #[test]
    fn icon_font_prefers_fluent_and_falls_back_to_mdl2() {
        assert_eq!(select_icon_font(true, true), Some("Segoe Fluent Icons"));
        assert_eq!(select_icon_font(false, true), Some("Segoe MDL2 Assets"));
        assert_eq!(select_icon_font(false, false), None);
    }
}

#[cfg(windows)]
const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\ValStretch.SingleInstance.Mutex";
#[cfg(windows)]
const SINGLE_INSTANCE_SHOW_EVENT_NAME: &str = "Local\\ValStretch.ShowMainWindow.Event";

/// Slint 的 `changed` 会延后触发；记录程序化写入值，直到对应回调真正到达。
struct PendingValueUpdate<T: Copy>(Cell<Option<T>>);

impl<T: Copy> Default for PendingValueUpdate<T> {
    fn default() -> Self {
        Self(Cell::new(None))
    }
}

impl<T: Copy + PartialEq> PendingValueUpdate<T> {
    fn mark(&self, value: T) {
        self.0.set(Some(value));
    }

    fn consume(&self, value: T) -> bool {
        if self.0.get() != Some(value) {
            return false;
        }
        self.0.set(None);
        true
    }
}

type PendingBoolUpdate = PendingValueUpdate<bool>;
type PendingIntUpdate = PendingValueUpdate<i32>;

fn ui_language(ui: &AppWindow) -> Language {
    Language::from_index(ui.get_language())
}

fn t(ui: &AppWindow, key: &str) -> String {
    i18n::t(ui_language(ui), key)
}

fn tr<I, S>(ui: &AppWindow, key: &str, args: I) -> String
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

fn driver_mode_list_separator(language: Language) -> &'static str {
    match language {
        Language::ZhCn | Language::ZhTw | Language::ZhHk | Language::Ja => "、",
        Language::En | Language::Ko | Language::Ru => ", ",
    }
}

fn create_driver_modes_message(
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

fn delete_driver_mode_message(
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

#[cfg(windows)]
struct TrayState {
    tray: WinTray,
    _timer: slint::Timer,
    last_language: Cell<Option<i32>>,
    last_auto_mode_state: Cell<Option<(bool, bool)>>,
}

#[cfg(not(windows))]
struct TrayState;

struct DriverHotkeyRuntime {
    store: DriverModeHotkeys,
    catalog_mode_ids: Vec<String>,
    captured: Option<DriverModeHotkeyBinding>,
}

#[cfg(windows)]
struct SingleInstance {
    mutex: windows::Win32::Foundation::HANDLE,
    show_event: windows::Win32::Foundation::HANDLE,
    _show_timer: Option<slint::Timer>,
}

#[cfg(windows)]
enum SingleInstanceAcquire {
    Primary(SingleInstance),
    AlreadyRunning,
}

#[cfg(windows)]
impl SingleInstance {
    fn acquire(wait_for_release: bool) -> anyhow::Result<SingleInstanceAcquire> {
        use anyhow::Context;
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

    fn listen_for_show_requests(&mut self, ui: &AppWindow) {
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

fn main() {
    if let Err(error) = run() {
        vs::diagnostics::record(
            "startup_failed",
            serde_json::json!({"error_chain":format!("{error:#}")}),
        );
        report_startup_error(&format!("{error:#}"));
    }
}

fn load_settings_with_recovery() -> anyhow::Result<Settings> {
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

fn load_hotkeys_with_recovery(language_index: i32) -> anyhow::Result<DriverModeHotkeys> {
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
fn report_startup_error(error: &str) {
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
fn report_startup_error(error: &str) {
    eprintln!("ValStretch 启动失败: {error}");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MonitorElevationDecision {
    Ready,
    Declined,
    Relaunched,
}

/// 在启动需要修改 Monitor devnode 的路线前确认管理员权限。
///
/// 这里不把整个应用声明为 requireAdministrator：普通启动和 HKCU Run 自启必须
/// 保持当前用户权限。只有具体操作确实需要提升时才显示 UAC 确认。
fn request_monitor_elevation(
    language: Language,
    purpose: elevation::ElevationPurpose,
) -> anyhow::Result<MonitorElevationDecision> {
    if monitor_device::process_is_elevated()? {
        return Ok(MonitorElevationDecision::Ready);
    }
    Ok(match elevation::prompt_and_relaunch(language, purpose)? {
        elevation::RelaunchOutcome::Declined => MonitorElevationDecision::Declined,
        elevation::RelaunchOutcome::Launched => MonitorElevationDecision::Relaunched,
    })
}

fn report_elevation_declined(ui: &AppWindow) {
    let message = t(ui, "elevation.declined_message");
    push_log(ui, &message);
    set_status(ui, &message, ToastKind::Warning);
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let elevated_restart =
        std::env::args_os().any(|arg| arg == OsStr::new(elevation::ELEVATED_RESTART_ARG));

    #[cfg(windows)]
    {
        let mut args = std::env::args_os();
        let _exe = args.next();
        match args.next() {
            Some(arg) if arg == OsStr::new("--export-diagnostics") => {
                let path = args.next().map(PathBuf::from)
                    .ok_or("缺少诊断报告目标路径；请使用 valstretch.exe --export-diagnostics C:\\可写目录\\report.zip 重试")?;
                if args.next().is_some() {
                    return Err("诊断导出只接受一个目标路径；路径含空格时请加双引号后重试".into());
                }
                let report = vs::diagnostics::export_report(&path)?;
                println!(
                    "{} ({} collection notices)",
                    report.path.display(),
                    report.warnings
                );
                return Ok(());
            }
            Some(arg) if arg == OsStr::new(PICK_FOLDER_HELPER_ARG) => {
                run_folder_picker_helper(args.next())?;
                return Ok(());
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
                return Ok(());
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
                return Ok(());
            }
            Some(arg) if arg == OsStr::new(legacy_route_recovery::WATCHDOG_HELPER_ARG) => {
                let parent_pid = args
                    .next()
                    .and_then(|value| value.to_string_lossy().parse::<u32>().ok())
                    .ok_or("旧 cfg/ini 路线看门狗缺少有效的父进程 PID")?;
                let transaction_id = args
                    .next()
                    .map(|value| value.to_string_lossy().into_owned())
                    .filter(|value| !value.is_empty())
                    .ok_or("旧 cfg/ini 路线看门狗缺少事务 ID")?;
                legacy_route_recovery::run_recovery_watchdog(parent_pid, &transaction_id)?;
                return Ok(());
            }
            _ => {}
        }
    }

    #[cfg(windows)]
    let mut single_instance = match SingleInstance::acquire(elevated_restart)? {
        SingleInstanceAcquire::Primary(instance) => instance,
        SingleInstanceAcquire::AlreadyRunning => return Ok(()),
    };

    // 默认日志级别 info；同时屏蔽 icu_provider 的换行分词警告。
    // 严格设置加载放在日志初始化后；拒绝旧 schema，不补字段或改写原文件。
    let runtime_logs = runtime_log::init("info,icu_provider=off")?;
    if let Err(error) = vs::diagnostics::init("application") {
        log::error!("自动诊断初始化失败: {error:#}。请检查应用数据目录的权限和磁盘空间，处理后重启 ValStretch 重试");
    }
    // Capture the unmodified environment before startup recovery or catalog cleanup.
    vs::diagnostics::checkpoint("startup", false);

    if let Some(resolution) = legacy_route_recovery::restore_pending_transaction().with_context(
        || {
            let path = legacy_route_recovery::journal_path()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "<无法解析 journal 路径>".to_string());
            format!(
                "恢复上次未完成的旧 cfg/ini 自动路线失败，journal 已保留（{path}）。请先关闭 VALORANT，按具体错误修复所列 ini/.valbak 文件权限或桌面模式问题，然后重新启动 ValStretch 重试；请勿手动删除 journal"
            )
        },
    )? {
        log::info!(
            "检测到上次未完成的旧 cfg/ini 自动路线，已恢复配置与桌面分辨率 {}x{}",
            resolution.0,
            resolution.1
        );
    }

    let mut controller = AppController::new(load_settings_with_recovery()?);
    let saved = &mut controller.settings;

    // 当前 UI 不依赖 GPU 渲染能力；固定使用软件渲染可显著降低空载内存占用。
    // Toast 必须在 HWND 创建时就带上“不进任务栏”的属性，否则首次 show() 会先让
    // Windows 外壳创建一个 VS-Toast 任务栏按钮，再由后续 Win32 调整移除。
    #[cfg(windows)]
    {
        use winit::platform::windows::WindowAttributesExtWindows;

        let backend = i_slint_backend_winit::Backend::builder()
            .with_renderer_name("software")
            .with_custom_application_handler(Box::new(UiAnimationPreferenceHandler))
            .with_window_attributes_hook(move |attributes| {
                if attributes.title == "VS-Toast" {
                    attributes.with_active(false).with_skip_taskbar(true)
                } else if attributes.title == "ValStretch" {
                    // 主窗口永久无边框；允许用户拖拽边缘调整大小（边缘命中测试由
                    // install_window_resize 的 WndProc 子类提供，见该函数说明）。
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

    // 用户可用 RUST_LOG 覆盖默认日志级别；icu_provider 的 CJK 换行分词警告已在上方过滤。
    let silent_start = std::env::args().skip(1).any(|arg| arg == "/silent");

    // 注册嵌入字体（Plus Jakarta Sans / JetBrains Mono）并配置 CJK 回落链。
    // Slint 1.19.1 使用 Fontique 0.12。
    // shared_collection() 返回 Slint 进程级共享字体集合，必须在 AppWindow::new() 之前调用。
    let icon_font = {
        use slint::fontique_012::fontique;

        let mut collection = slint::fontique_012::shared_collection();

        // 可变字体：单文件覆盖全部字重（Plus Jakarta Sans 200–800、JetBrains Mono 全字重）。
        // Blob 直接持有静态内嵌切片，避免每次启动复制两份完整字体数据。
        let plus_jakarta = fontique::Blob::new(Arc::new(include_bytes!(
            "../assets/fonts/PlusJakartaSans-VF.ttf"
        ) as &'static [u8]));
        let jetbrains_mono = fontique::Blob::new(Arc::new(include_bytes!(
            "../assets/fonts/JetBrainsMono-VF.ttf"
        ) as &'static [u8]));
        collection.register_fonts(plus_jakarta, None);
        collection.register_fonts(jetbrains_mono, None);

        // CJK 回落链：PingFang SC → Hiragino Sans GB → 微软雅黑。
        // Windows 上前两个 family_id 返回 None 自动跳过，仅微软雅黑命中；
        // macOS 上 PingFang SC 优先命中。用 append（而非 set）保留 fontique 默认回落，绝不丢 CJK。
        collection.load_system_fonts();
        let icon_font = select_icon_font(
            collection.family_id(FLUENT_ICON_FONT).is_some(),
            collection.family_id(MDL2_ICON_FONT).is_some(),
        );
        let hani = fontique::FallbackKey::new(fontique::Script::from_bytes(*b"Hani"), None);
        // 先 collect 成 Vec 释放对 collection 的可变借用，否则 append_fallbacks 无法再次借用。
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
    };

    let ui = AppWindow::new()?;
    ui.on_translate(|language, key, args| {
        let args = args.iter().collect::<Vec<_>>();
        i18n::tr(Language::from_index(language), key.as_str(), &args).into()
    });
    ui.set_translations_ready(true);

    // 独立的屏幕通知窗口（懒显示；创建时已设为不激活、不进入任务栏）。
    let toast = ToastWindow::new()?;
    SlintAdapter::initialize_window(&ui, &toast, icon_font);

    // 将创建主窗口前载入的设置同步到界面。
    let mut config_root_cn = saved.config_root_cn.clone();
    let mut config_root_intl = saved.config_root_intl.clone();
    if saved.config_region == 0 && config_root_cn.is_empty() && !saved.config_root.is_empty() {
        config_root_cn = saved.config_root.clone();
    }
    if saved.config_region == 1 && config_root_intl.is_empty() && !saved.config_root.is_empty() {
        config_root_intl = saved.config_root.clone();
    }
    let mut active_config_root = if saved.config_region == 0 {
        config_root_cn.clone()
    } else {
        config_root_intl.clone()
    };
    if saved.auto_mode && active_config_root.is_empty() && !saved.config_root.is_empty() {
        active_config_root = saved.config_root.clone();
    }
    ui.set_config_root_cn(config_root_cn.clone().into());
    ui.set_config_root_intl(config_root_intl.clone().into());
    ui.set_config_region(saved.config_region);
    ui.set_manual_config_region(saved.manual_config_region);
    ui.set_monitor_auto_target_mode_id(saved.monitor_auto_target_mode_id.clone().into());
    ui.set_monitor_auto_guide_delay_ms(saved.monitor_auto_guide_delay_ms as i32);
    ui.set_monitor_auto_modify_cfg(saved.monitor_auto_modify_cfg);
    ui.set_monitor_auto_window_mode(saved.monitor_auto_window_mode);
    ui.set_monitor_auto_fill(saved.monitor_auto_fill);
    ui.set_config_root(active_config_root.clone().into());
    ui.set_target_width(saved.width as i32);
    ui.set_target_height(saved.height as i32);
    ui.set_resolution_route(saved.resolution_route);
    ui.set_auto_mode(saved.auto_mode);
    ui.set_mode(saved.mode);
    ui.set_show_log(saved.show_log);
    ui.set_launch_at_startup(saved.launch_at_startup);
    ui.set_startup_minimized_to_tray(saved.startup_minimized_to_tray);
    ui.set_close_to_tray(saved.close_to_tray);
    ui.set_dark_mode(saved.dark_mode);
    ui.set_ui_animations(saved.ui_animations);
    apply_ui_animation_preference(saved.ui_animations);
    SlintAdapter::set_dark_mode(&toast, saved.dark_mode);
    ui.set_language(saved.language);
    ui.set_notify_enabled(saved.notify_enabled);
    ui.set_notify_position(saved.notify_position);
    ui.set_notify_duration_secs(saved.notify_duration_secs as i32);
    ui.set_poll_interval_ms(saved.poll_interval_ms as i32);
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
                    // 底层错误已经带有针对具体根因（组件缺失 / 版本过旧 / 权限）的处理步骤，
                    // 这里只补上"处理完成后如何重试"，不再叠加可能与根因冲突的安装引导。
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
    ui.set_donation_url(
        option_env!("VALSTRETCH_DONATION_URL")
            .unwrap_or("https://ko-fi.com/zyphrzero")
            .into(),
    );
    ui.set_disclaimer_seen(saved.disclaimer_seen);
    if !saved.disclaimer_seen {
        ui.set_disclaimer_visible(true);
    }

    // 显示当前桌面分辨率（启动时当前即为原始分辨率）。
    match display::get_current_resolution() {
        Ok((w, h)) => {
            ui.set_current_res(spaced_res(w, h));
            ui.set_original_res(spaced_res(w, h));
        }
        Err(e) => log::warn!("读取当前分辨率失败: {e}"),
    }

    // 启动时若已有保存的安装或配置目录，分别自动检测国服 / 国际服配置状态，
    // 让主页能够直接显示每个区服是否可用。
    for region in [0, 1] {
        let files = refresh_ini_files_for_region(&ui, region);
        if !files.is_empty() {
            push_log(
                &ui,
                &format_auto_detected_existing(&ui, region, files.len()),
            );
        }
    }

    // 自动监控句柄：AppRuntime 持有所有后台 Monitor 槽位；与原有 cfg/ini 路线完全独立。
    let app_runtime = AppRuntime::new();
    let monitor_slot = app_runtime.monitor_slot.clone();
    let monitor_disable_slot: ManualMonitorSlot = app_runtime.monitor_disable_slot.clone();
    ui.set_monitor_route_active(false);

    // 手动模式下，记录“应用前”的桌面分辨率，供「恢复原始配置」切回。
    let saved_res_slot: Rc<RefCell<Option<(u32, u32)>>> = Rc::new(RefCell::new(None));
    let mut startup_auto_mode = saved.auto_mode;
    let mut startup_relaunch_requested = false;
    let tray_state: Rc<RefCell<Option<TrayState>>> = Rc::new(RefCell::new(None));
    let driver_hotkey_state = Rc::new(RefCell::new(DriverHotkeyRuntime {
        store: load_hotkeys_with_recovery(saved.language)?,
        catalog_mode_ids: Vec::new(),
        captured: None,
    }));
    let language_state = Arc::new(AtomicI32::new(saved.language));

    // 自动事务只持久化 Monitor 和完整显示快照。先严格解析 journal；只有确认存在
    // 待恢复事务时才请求管理员权限，避免把 schema/JSON 错误误判成提权问题。
    match monitor_disable_auto::load_pending_journal() {
        Ok(None) => {}
        Ok(Some(_)) => match request_monitor_elevation(
            ui_language(&ui),
            elevation::ElevationPurpose::PendingMonitorRecovery,
        ) {
            Ok(MonitorElevationDecision::Ready) => {
                match monitor_disable_auto::restore_pending_transaction() {
                    Ok(true) => push_log(&ui, &t(&ui, "runtime.monitor_auto_pending_restored")),
                    Ok(false) => {}
                    Err(error) => {
                        push_log(
                            &ui,
                            &tr(
                                &ui,
                                "runtime.monitor_auto_pending_restore_failed",
                                [format!("{error:#}")],
                            ),
                        );
                        set_status_silent(
                            &ui,
                            &t(&ui, "runtime.monitor_auto_restore_status_failed"),
                            ToastKind::Error,
                        );
                    }
                }
            }
            Ok(MonitorElevationDecision::Declined) => {
                startup_auto_mode = false;
                ui.set_auto_mode(false);
                report_elevation_declined(&ui);
                set_status_silent(
                    &ui,
                    &t(&ui, "runtime.monitor_auto_restore_status_failed"),
                    ToastKind::Error,
                );
            }
            Ok(MonitorElevationDecision::Relaunched) => {
                startup_relaunch_requested = true;
                startup_auto_mode = false;
                ui.set_auto_mode(false);
            }
            Err(error) => {
                startup_auto_mode = false;
                ui.set_auto_mode(false);
                let message = tr(
                    &ui,
                    "runtime.monitor_auto_pending_restore_failed",
                    [format!(
                        "检查管理员权限或启动管理员实例失败: {error:#}。journal 已保留，请按错误提示处理后重新启动 ValStretch"
                    )],
                );
                push_log(&ui, &format_error_line(&ui, &message));
                set_status_silent(
                    &ui,
                    &t(&ui, "runtime.monitor_auto_restore_status_failed"),
                    ToastKind::Error,
                );
            }
        },
        Err(error) => {
            let message = tr(
                &ui,
                "runtime.monitor_auto_pending_restore_failed",
                [format!("{error:#}")],
            );
            push_log(&ui, &format_error_line(&ui, &message));
            set_status_silent(
                &ui,
                &t(&ui, "runtime.monitor_auto_restore_status_failed"),
                ToastKind::Error,
            );
        }
    }

    // 自动事务的恢复优先级更高。管理员重启已请求时由新实例继续处理，不在旧实例中
    // 再弹第二次确认；否则按同样的严格解析与权限检查处理手动事务。
    if !startup_relaunch_requested {
        match monitor_disable_route::load_pending_journal() {
            Ok(None) => {}
            Ok(Some(_)) => match request_monitor_elevation(
                ui_language(&ui),
                elevation::ElevationPurpose::PendingMonitorRecovery,
            ) {
                Ok(MonitorElevationDecision::Ready) => {
                    match monitor_disable_route::restore_pending_transaction() {
                        Ok(true) => {
                            push_log(&ui, &t(&ui, "runtime.monitor_route_pending_restored"))
                        }
                        Ok(false) => {}
                        Err(error) => {
                            push_log(
                                &ui,
                                &tr(
                                    &ui,
                                    "runtime.monitor_route_pending_restore_failed",
                                    [format!("{error:#}")],
                                ),
                            );
                            set_status_silent(
                                &ui,
                                &t(&ui, "runtime.monitor_route_restore_status_failed"),
                                ToastKind::Error,
                            );
                        }
                    }
                }
                Ok(MonitorElevationDecision::Declined) => {
                    startup_auto_mode = false;
                    ui.set_auto_mode(false);
                    report_elevation_declined(&ui);
                    set_status_silent(
                        &ui,
                        &t(&ui, "runtime.monitor_route_restore_status_failed"),
                        ToastKind::Error,
                    );
                }
                Ok(MonitorElevationDecision::Relaunched) => {
                    startup_relaunch_requested = true;
                    startup_auto_mode = false;
                    ui.set_auto_mode(false);
                }
                Err(error) => {
                    startup_auto_mode = false;
                    ui.set_auto_mode(false);
                    let message = tr(
                        &ui,
                        "runtime.monitor_route_pending_restore_failed",
                        [format!(
                            "检查管理员权限或启动管理员实例失败: {error:#}。journal 已保留，请按错误提示处理后重新启动 ValStretch"
                        )],
                    );
                    push_log(&ui, &format_error_line(&ui, &message));
                    set_status_silent(
                        &ui,
                        &t(&ui, "runtime.monitor_route_restore_status_failed"),
                        ToastKind::Error,
                    );
                }
            },
            Err(error) => {
                let message = tr(
                    &ui,
                    "runtime.monitor_route_pending_restore_failed",
                    [format!("{error:#}")],
                );
                push_log(&ui, &format_error_line(&ui, &message));
                set_status_silent(
                    &ui,
                    &t(&ui, "runtime.monitor_route_restore_status_failed"),
                    ToastKind::Error,
                );
            }
        }
    }

    let startup_key = if saved.resolution_route == 1 {
        "runtime.app_started_monitor_route"
    } else {
        "runtime.app_started"
    };
    push_log(&ui, &t(&ui, startup_key));
    drain_runtime_logs(&ui, &runtime_logs);
    let _runtime_log_timer = start_runtime_log_timer(&ui, runtime_logs);

    // ---- Windows 性能优化：即时查询与应用均在后台线程执行 ----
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

    // ---- 浏览文件夹 ----
    {
        let ui_weak = ui.as_weak();
        ui.on_browse_folder(move || {
            let ui = ui_weak.unwrap();
            if ui.get_auto_mode() {
                return;
            }
            if let Some(path) = browse_folder(&ui) {
                ui.set_config_root(path.into());
                save_settings(&ui);
            }
        });
    }

    // ---- 打开 ValStretch 应用数据目录（运行日志、设置和诊断副本） ----
    {
        let ui_weak = ui.as_weak();
        ui.on_open_config_directory(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            open_config_directory(&ui);
        });
    }

    // ---- 导出本地诊断报告（文件对话框和打包均在后台） ----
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

    // ---- 自动检测当前区服的安装或配置目录 ----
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

    // ---- 路径变更后自动刷新当前区服检测结果 ----
    {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let language_state = language_state.clone();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_config_root_changed(move || {
            let ui = ui_weak.unwrap();
            if ui.get_syncing_config_root_from_region() {
                return;
            }
            refresh_ini_files_for_region(&ui, ui.get_config_region());
            if ui.get_auto_mode() {
                refresh_auto_mode_after_config_root_changed(
                    &ui,
                    &monitor_slot,
                    &monitor_disable_slot,
                    &language_state,
                    &driver_hotkey_state,
                    &tray_state,
                );
            } else {
                save_settings(&ui);
            }
        });
    }

    // ---- 区服切换后刷新当前槽的配置文件列表 ----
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
            save_settings(&ui);
        });
    }

    // ---- 手动应用拉伸配置（改 ini + 切换桌面分辨率）----
    {
        let ui_weak = ui.as_weak();
        let saved_res = saved_res_slot.clone();
        ui.on_apply_config(move || {
            let ui = ui_weak.unwrap();
            let settings = match current_settings(&ui) {
                Ok(settings) => settings,
                Err(e) => {
                    push_log(&ui, &format_validation_failed(&ui, &e));
                    set_status(
                        &ui,
                        &t(&ui, "runtime.validation_failed_title"),
                        ToastKind::Error,
                    );
                    return;
                }
            };
            if settings.resolution_route == 1 {
                let message = t(&ui, "runtime.monitor_route_manual_only");
                push_log(&ui, &message);
                set_status(&ui, &message, ToastKind::Warning);
                return;
            }
            let region = ui.get_manual_config_region();
            let root = region_root(&ui, region);
            let w = settings.width;
            let h = settings.height;
            let res = ResolutionConfig::new(w, h);
            let files = refresh_ini_files_for_region(&ui, region);
            if files.is_empty() {
                if root.as_os_str().is_empty() {
                    push_log(&ui, &t(&ui, "runtime.apply_no_path"));
                } else {
                    push_log(&ui, &t(&ui, "runtime.apply_no_file"));
                }
                set_status(
                    &ui,
                    &t(&ui, "runtime.config_not_found_status"),
                    ToastKind::Warning,
                );
                return;
            }
            let mut ok = 0usize;
            let mut first_write_failure = None;
            for f in &files {
                match config::apply_with_backup(f, &res) {
                    Ok(()) => ok += 1,
                    Err(e) => {
                        log::error!("手动写入 VALORANT 配置失败（{}）: {e:#}", f.display());
                        let message = format_write_failed(&ui, &e);
                        push_log(&ui, &message);
                        first_write_failure.get_or_insert(message);
                    }
                }
            }
            push_log(&ui, &format_apply_config_done(&ui, w, h, ok, files.len()));

            // 切换桌面分辨率：首次应用前记录当前分辨率，供恢复时切回。
            if saved_res.borrow().is_none() {
                if let Ok(cur) = display::get_current_resolution() {
                    *saved_res.borrow_mut() = Some(cur);
                    ui.set_original_res(spaced_res(cur.0, cur.1));
                }
            }
            let resolution_switch_failure = match display::set_resolution(w, h) {
                Ok(()) => {
                    push_log(&ui, &format_resolution_switched(&ui, w, h));
                    ui.set_current_res(spaced_res(w, h));
                    None
                }
                Err(e) => {
                    let message = format_resolution_switch_failed(&ui, &e);
                    push_log(&ui, &message);
                    Some(message)
                }
            };

            // 自动把 GPU 缩放设为全屏，消除两侧黑边（仅 NVIDIA）。
            match scaling::apply_fullscreen_scaling() {
                ScalingReport::Applied { targets, warning } => {
                    push_log(&ui, &format_scaling_applied(&ui, targets));
                    if let Some(warning) = warning {
                        push_log(&ui, &format_scaling_warning(&ui, &warning));
                    }
                }
                ScalingReport::NoTargets => push_log(&ui, &t(&ui, "runtime.scaling_no_targets")),
                ScalingReport::Failed(e) => push_log(&ui, &format_scaling_failed(&ui, &e)),
            }

            save_settings(&ui);
            match (first_write_failure, resolution_switch_failure) {
                (None, None) => set_status(
                    &ui,
                    &t(&ui, "runtime.apply_status_success"),
                    ToastKind::Success,
                ),
                (Some(config_error), None) => set_status(
                    &ui,
                    &format!(
                        "{config_error}\n当前状态：{}",
                        format_resolution_switched(&ui, w, h)
                    ),
                    ToastKind::Error,
                ),
                (None, Some(resolution_error)) => {
                    set_status(&ui, &resolution_error, ToastKind::Error)
                }
                (Some(config_error), Some(resolution_error)) => set_status(
                    &ui,
                    &format!("{config_error}\n{resolution_error}"),
                    ToastKind::Error,
                ),
            }
        });
    }

    // ---- 手动恢复原始配置（还原 ini + 切回桌面分辨率）----
    {
        let ui_weak = ui.as_weak();
        let saved_res = saved_res_slot.clone();
        ui.on_restore_config(move || {
            let ui = ui_weak.unwrap();
            if ui.get_resolution_route() == 1 {
                let message = t(&ui, "runtime.monitor_route_manual_only");
                push_log(&ui, &message);
                return;
            }
            let region = ui.get_manual_config_region();
            let files = refresh_ini_files_for_region(&ui, region);
            if files.is_empty() {
                push_log(&ui, &t(&ui, "runtime.restore_no_file"));
                return;
            }
            let mut ok = 0usize;
            let mut missing = 0usize;
            let mut first_restore_failure = None;
            for f in &files {
                match config::restore_backup(f) {
                    Ok(true) => ok += 1,
                    Ok(false) => missing += 1,
                    Err(e) => {
                        log::error!("手动恢复 VALORANT 配置失败（{}）: {e:#}", f.display());
                        let message = format_restore_failed(&ui, &e);
                        push_log(&ui, &message);
                        first_restore_failure.get_or_insert(message);
                    }
                }
            }
            push_log(&ui, &format_restore_done(&ui, ok, missing));

            // 切回应用前的桌面分辨率。
            let mut resolution_restore_success = None;
            let mut resolution_restore_failure = None;
            let original_resolution = *saved_res.borrow();
            if let Some((w, h)) = original_resolution {
                match display::set_resolution(w, h) {
                    Ok(()) => {
                        let message = format_resolution_restored(&ui, w, h);
                        push_log(&ui, &message);
                        ui.set_current_res(spaced_res(w, h));
                        *saved_res.borrow_mut() = None;
                        resolution_restore_success = Some(message);
                    }
                    Err(e) => {
                        let message = format_resolution_restore_failed(&ui, &e);
                        push_log(&ui, &message);
                        resolution_restore_failure = Some(message);
                    }
                }
            }

            match (first_restore_failure, resolution_restore_failure) {
                (None, None) => set_status(
                    &ui,
                    &t(&ui, "runtime.restore_status_success"),
                    ToastKind::Success,
                ),
                (Some(config_error), None) => {
                    let message = resolution_restore_success
                        .map_or(config_error.clone(), |status| {
                            format!("{config_error}\n当前状态：{status}")
                        });
                    set_status(&ui, &message, ToastKind::Error);
                }
                (None, Some(resolution_error)) => {
                    set_status(&ui, &resolution_error, ToastKind::Error)
                }
                (Some(config_error), Some(resolution_error)) => set_status(
                    &ui,
                    &format!("{config_error}\n{resolution_error}"),
                    ToastKind::Error,
                ),
            }
        });
    }

    // ---- 禁用 Monitor 路线：设备开启/禁用与模式管理完全独立 ----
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

            match request_monitor_elevation(
                ui_language(&ui),
                elevation::ElevationPurpose::ManualMonitor,
            ) {
                Ok(MonitorElevationDecision::Ready) => {}
                Ok(MonitorElevationDecision::Declined) => {
                    report_elevation_declined(&ui);
                    return;
                }
                Ok(MonitorElevationDecision::Relaunched) => {
                    quit_application(&monitor_slot, &monitor_disable_slot, &tray_state);
                    return;
                }
                Err(error) => {
                    let message = tr(
                        &ui,
                        "runtime.monitors_disable_failed",
                        [format!(
                            "检查管理员权限失败: {error:#}。请确认 UAC 未被禁用，并重新触发本操作重试"
                        )],
                    );
                    push_log(&ui, &format_error_line(&ui, &message));
                    set_status(&ui, &message, ToastKind::Error);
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
        ui.on_refresh_monitor_auto_config(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            refresh_monitor_auto_page_async(&ui);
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
            if ui.get_resolution_route() != 1
                || ui.get_driver_mode_busy()
                || ui.get_monitor_panel_busy()
            {
                return;
            }
            let automatic_active = ui.get_auto_mode();
            if automatic_active
                && !matches!(ui.get_monitor_auto_phase_key().as_str(),
                    "monitor_auto.phase_active" | "monitor_auto.phase_changed")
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
                match request_monitor_elevation(
                    ui_language(&ui),
                    elevation::ElevationPurpose::ManualMonitor,
                ) {
                    Ok(MonitorElevationDecision::Ready) => {}
                    Ok(MonitorElevationDecision::Declined) => {
                        MONITOR_STATUS_REFRESHING.store(false, Ordering::SeqCst);
                        report_elevation_declined(&ui);
                        return;
                    }
                    Ok(MonitorElevationDecision::Relaunched) => {
                        MONITOR_STATUS_REFRESHING.store(false, Ordering::SeqCst);
                        quit_application(&monitor_slot, &monitor_disable_slot, &tray_state);
                        return;
                    }
                    Err(error) => {
                        MONITOR_STATUS_REFRESHING.store(false, Ordering::SeqCst);
                        let message = tr(
                            &ui,
                            "runtime.monitor_state_change_failed",
                            [
                                instance_id.to_string(),
                                format!("检查管理员权限失败: {error:#}。请确认 UAC 未被禁用，然后再次切换该显示器状态重试"),
                            ],
                        );
                        push_log(&ui, &format_error_line(&ui, &message));
                        set_status(&ui, &message, ToastKind::Error);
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
                        Err(error) => {
                            (None, Err(error), monitor_device::enumerate_present_monitors())
                        }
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
                            let message = tr(
                                &ui,
                                "runtime.monitor_state_changed",
                                [instance_id, state],
                            );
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

    // ---- NVIDIA / AMD custom mode 管理 ----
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
                            ui.set_original_res(spaced_res(original.width, original.height));
                            ui.set_current_res(spaced_res(original.width, original.height));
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
    // ---- 分辨率路线切换 ----
    {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_resolution_route_changed(move |route| {
            let ui = ui_weak.unwrap();
            if let Some(mut monitor) = monitor_slot.borrow_mut().take() {
                monitor.stop();
            }
            ui.set_auto_mode(false);
            if route == 1 {
                refresh_driver_modes_async(&ui, false);
            } else {
                if let Err(error) =
                    replace_registered_driver_hotkeys(&ui, &driver_hotkey_state, &tray_state, false)
                {
                    report_driver_mode_error(&ui, "runtime.driver_hotkey_register_failed", &error);
                }
            }
            refresh_all_region_config_status(&ui);
            save_settings(&ui);
        });
    }

    // ---- 自动模式开关 ----
    {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let language_state = language_state.clone();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_auto_mode_toggled(move |checked| {
            let ui = ui_weak.unwrap();
            // 手动切换：需要弹通知反馈给用户。
            set_auto_mode(
                &ui,
                AutoModeRuntime {
                    monitor_slot: &monitor_slot,
                    monitor_disable_slot: &monitor_disable_slot,
                    language_state: &language_state,
                    driver_hotkey_state: &driver_hotkey_state,
                    tray_state: &tray_state,
                },
                checked,
                true,
            );
        });
    }

    // ---- 无边框窗口操作 ----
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

    // ---- 面板高度缩放（展开/收起高级抽屉、打开弹窗时，带缓动动画）----
    // 声明式 height/min-height 约束在当前后端不能驱动 OS 窗口缩放，改由此处主动 set_size。
    // 高度变化用 easeOutCubic 缓动逐帧逼近目标值；连续触发（如快速切换页面）时以代次防抖取消旧动画，
    // 新动画以「当前实际窗口高度」为起点，保证衔接平滑。
    let anim_gen = Arc::new(AtomicU64::new(0));
    {
        let ui_weak = ui.as_weak();
        let anim_gen = anim_gen.clone();
        ui.on_resize_panel(move |h| {
            let ui = match ui_weak.upgrade() {
                Some(ui) => ui,
                None => return,
            };
            // 高度下限：用户拖拽记忆的高度（window-height）。页面切换只负责补足页面所需高度，
            // 不把用户自定义的更大尺寸收回去；宽度始终保留用户的当前宽度（不再固定 400px）。
            let floor = ui.get_window_height() as f32;
            let target = h.max(floor).max(120.0);

            // 起点：当前窗口逻辑尺寸（物理像素按 scale 还原为逻辑值）。
            let scale = ui.window().scale_factor();
            let cur = ui.window().size();
            let start = cur.height as f32 / scale;
            let start_w = cur.width as f32 / scale;

            // 差异过小直接设值，避免无意义动画抖动。
            if (target - start).abs() < 0.5 {
                ui.window()
                    .set_size(slint::LogicalSize::new(start_w, target));
                return;
            }

            // 取消可能仍在进行的旧动画，记录本次代次。
            let my_gen = anim_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let ui_weak_anim = ui.as_weak();
            let anim_gen_thread = anim_gen.clone();
            std::thread::spawn(move || {
                // 约 180ms / 16ms ≈ 11 帧（~60fps）的过渡。
                const STEPS: u32 = 11;
                const FRAME_MS: u64 = 16;
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    // easeOutCubic：起步快、收尾缓，符合窗口展开/收起的自然观感。
                    let e = 1.0 - (1.0 - t).powi(3);
                    let cur_h = start + (target - start) * e;
                    if anim_gen_thread.load(Ordering::SeqCst) != my_gen {
                        return; // 已被更新的 resize 取消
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

    // ---- 屏幕通知（独立窗口，显示在主屏右下角，不压在面板上、不抢游戏焦点）----
    // 自动隐藏用线程 + 代次防抖驱动（不依赖 Slint 定时器，跨平台可靠）。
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
            let toast = match toast_weak.upgrade() {
                Some(t) => t,
                None => return,
            };
            // 位置与停留时长来自已校验的应用设置。
            let ui = match ui_weak.upgrade() {
                Some(ui) => ui,
                None => return,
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
            // 实体化窗口（触发 winit 在事件循环里创建原生窗口）。内容暂隐，等定位后再显。
            let _ = toast.show();

            // winit 异步创建窗口，show() 返回时原生窗口未必已就绪，且该后端按 Slint 句柄取
            // 二级窗口的 HWND 不可靠。改由独立线程轮询「VS-Toast」标题拿 HWND（与 hide_toast_win
            // 一致、对该窗口可靠），就绪后一次性完成「定位 + 置顶 + NOACTIVATE/TOOLWINDOW 样式」，
            // 再回到 UI 线程显示内容。首次 HWND 未就绪时绝不揭示内容，避免默认位置窗口闪现。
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

                // 原生窗口真正可见后才开始计时；悬停期间不消耗剩余停留时长。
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

    // ---- NVIDIA 缩放模式 / 设备：高级设置直接读写 NVIDIA 驱动 ----
    let current_nvidia_scaling_settings = Rc::new(Cell::new(nvidia_scaling_settings));
    let pending_scaling_method = Rc::new(PendingIntUpdate::default());
    let pending_scaling_device = Rc::new(PendingIntUpdate::default());
    {
        let ui_weak = ui.as_weak();
        let current = current_nvidia_scaling_settings.clone();
        let pending = pending_scaling_method.clone();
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
        let current = current_nvidia_scaling_settings.clone();
        let pending = pending_scaling_device.clone();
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
    let pending_scaling_override = Rc::new(PendingBoolUpdate::default());

    // ---- NVIDIA 缩放覆盖：高级设置开关直接读写 NVIDIA 驱动，游戏生命周期不再改动 ----
    {
        let ui_weak = ui.as_weak();
        let pending = pending_scaling_override.clone();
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
        let current = current_nvidia_scaling_settings.clone();
        let pending_method = pending_scaling_method.clone();
        let pending_device = pending_scaling_device.clone();
        let pending = pending_scaling_override.clone();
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
                        pending.mark(enabled);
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

    // ---- AMD 显示缩放：三种模式、GPU 缩放、整倍缩放与 HDCP 独立读写 ----
    let current_amd_scaling_settings = Rc::new(Cell::new(amd_scaling_settings));
    let pending_amd_scaling_method = Rc::new(PendingIntUpdate::default());
    let pending_amd_gpu_scaling = Rc::new(PendingBoolUpdate::default());
    let pending_amd_integer_scaling = Rc::new(PendingBoolUpdate::default());
    let pending_amd_hdcp = Rc::new(PendingBoolUpdate::default());
    {
        let ui_weak = ui.as_weak();
        let current = current_amd_scaling_settings.clone();
        let pending = pending_amd_scaling_method.clone();
        ui.on_amd_scaling_method_changed(move |index| {
            if pending.consume(index) || detected_scaling_vendor != Some(ScalingVendor::Amd) {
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
        let current = current_amd_scaling_settings.clone();
        let pending = pending_amd_gpu_scaling.clone();
        let pending_method = pending_amd_scaling_method.clone();
        let pending_integer = pending_amd_integer_scaling.clone();
        let pending_hdcp = pending_amd_hdcp.clone();
        ui.on_amd_gpu_scaling_changed(move |enabled| {
            if pending.consume(enabled) || detected_scaling_vendor != Some(ScalingVendor::Amd) {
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
        let current = current_amd_scaling_settings.clone();
        let pending = pending_amd_integer_scaling.clone();
        ui.on_amd_integer_scaling_changed(move |enabled| {
            if pending.consume(enabled) || detected_scaling_vendor != Some(ScalingVendor::Amd) {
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
        let current = current_amd_scaling_settings.clone();
        let pending = pending_amd_hdcp.clone();
        ui.on_amd_hdcp_changed(move |enabled| {
            if pending.consume(enabled) || detected_scaling_vendor != Some(ScalingVendor::Amd) {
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
        let current = current_amd_scaling_settings.clone();
        let pending_method = pending_amd_scaling_method.clone();
        let pending_gpu = pending_amd_gpu_scaling.clone();
        let pending_integer = pending_amd_integer_scaling.clone();
        let pending_hdcp = pending_amd_hdcp.clone();
        ui.on_sync_amd_scaling_settings(move || {
            if detected_scaling_vendor != Some(ScalingVendor::Amd) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            match scaling::get_primary_amd_scaling_settings() {
                Ok(settings) => {
                    current.set(settings);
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

    // ---- 持久化应用设置 ----
    {
        let ui_weak = ui.as_weak();
        let persisted_autostart = Rc::new(Cell::new((
            saved.launch_at_startup,
            saved.startup_minimized_to_tray,
        )));
        let pending_autostart = Rc::new(Cell::new(None));
        let persisted_autostart_for_callback = Rc::clone(&persisted_autostart);
        let pending_autostart_for_callback = Rc::clone(&pending_autostart);
        ui.on_persist_settings(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let current_autostart = (
                    ui.get_launch_at_startup(),
                    ui.get_startup_minimized_to_tray(),
                );
                if pending_autostart_for_callback.get() == Some(current_autostart) {
                    pending_autostart_for_callback.set(None);
                }
                persist_settings(
                    &ui,
                    &persisted_autostart_for_callback,
                    &pending_autostart_for_callback,
                );
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let tray_state = tray_state.clone();
        let language_state = language_state.clone();
        ui.on_language_changed(move || {
            if let Some(ui) = ui_weak.upgrade() {
                language_state.store(ui.get_language(), Ordering::SeqCst);
                sync_runtime_text(&ui, &tray_state);
            }
        });
    }

    ui.on_ui_animations_changed(apply_ui_animation_preference);

    let theme_anim_gen = Arc::new(AtomicU64::new(0));
    let theme_anim_timer: Rc<RefCell<Option<slint::Timer>>> = Rc::new(RefCell::new(None));

    // ---- 明暗切换：主窗口做交叉淡化，并把主题同步到独立的通知窗口 ----
    {
        let toast_weak = toast.as_weak();
        let ui_weak = ui.as_weak();
        let theme_anim_gen = theme_anim_gen.clone();
        let theme_anim_timer = theme_anim_timer.clone();
        ui.on_theme_toggled(move |dark| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let old_dark = ui.get_dark_mode();
            if old_dark == dark {
                return;
            }

            let my_gen = theme_anim_gen.fetch_add(1, Ordering::SeqCst) + 1;

            // Slint 1.17.1 起，软件渲染器会为透明窗口返回正确的 RGBA 快照：
            // 客户区保持不透明，无边框模式的四个圆角保持透明。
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

    // ---- 用默认浏览器打开外链（「关于」里的 GitHub 入口）----
    ui.on_open_url(move |url| {
        let u = url.to_string();
        #[cfg(windows)]
        {
            // 经 cmd 的 start → ShellExecute 打开默认浏览器；CREATE_NO_WINDOW 避免 cmd 黑框一闪。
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
        {
            let _ = u;
        }
    });

    // ---- 鼠标灵敏度换算 ----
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

    // ---- 关闭窗口时停止监控并还原 ----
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

    // 启动时按当前路线设置主页尺寸（声明式约束在该后端不能驱动原生窗口）。
    // 窗口大小支持用户拖拽自定义：宽度取记忆值（下限 400），高度取「页面所需高度」与记忆值的较大者；
    // 实际启动尺寸回写到 UI 属性，作为后续自动高度调整的下限（window-height）。
    let required_height: f32 = if saved.resolution_route == 1 {
        if saved.mode == 0 {
            800.0
        } else {
            620.0
        }
    } else {
        392.0
    };
    let start_width = (saved.window_width as f32).max(MAIN_WINDOW_WIDTH);
    let start_height = required_height.max(saved.window_height as f32);
    ui.set_window_width(start_width.round() as i32);
    ui.set_window_height(start_height.round() as i32);
    ui.window()
        .set_size(slint::LogicalSize::new(start_width, start_height));
    center_window_on_current_display(ui.window());

    #[cfg(windows)]
    {
        use i_slint_backend_winit::{EventResult, WinitWindowAccessor};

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

    set_window_icon(ui.window());
    // winit 的原生窗口要到事件循环里才实体化，new() 时往往拿不到 HWND，
    // 故另起一个短延时线程，等窗口显示后再在 UI 线程补一次图标，并安装边缘缩放子类。
    {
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
            // 自启动同步失败不再中止启动：失败只影响下次登录自启，主功能应继续可用。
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
        // `runas` 子进程已开始等待单实例锁。让当前事件循环启动后立即退出，
        // 从而按正常析构顺序释放窗口、线程和互斥量，避免强制终止造成残留状态。
        slint::Timer::single_shot(Duration::from_millis(0), || {
            let _ = slint::quit_event_loop();
        });
    }

    if startup_auto_mode && !startup_relaunch_requested && saved.resolution_route == 1 {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let language_state = language_state.clone();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        ui.on_startup_driver_modes_ready(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            // The user may have disabled automatic mode while the startup probe was running.
            if !ui.get_auto_mode() {
                return;
            }
            set_auto_mode(
                &ui,
                AutoModeRuntime {
                    monitor_slot: &monitor_slot,
                    monitor_disable_slot: &monitor_disable_slot,
                    language_state: &language_state,
                    driver_hotkey_state: &driver_hotkey_state,
                    tray_state: &tray_state,
                },
                true,
                false,
            );
        });
    }
    if startup_auto_mode && !startup_relaunch_requested && saved.resolution_route == 0 {
        let ui_weak = ui.as_weak();
        let monitor_slot = monitor_slot.clone();
        let monitor_disable_slot = monitor_disable_slot.clone();
        let language_state = language_state.clone();
        let driver_hotkey_state = driver_hotkey_state.clone();
        let tray_state = tray_state.clone();
        slint::Timer::single_shot(Duration::from_millis(0), move || {
            if let Some(ui) = ui_weak.upgrade() {
                // 静默恢复：自动模式是上次会话遗留的开启状态，无需再次弹通知打扰用户。
                // 状态文案仍会更新（面板显示当前状态），仅不触发屏幕通知。
                set_auto_mode(
                    &ui,
                    AutoModeRuntime {
                        monitor_slot: &monitor_slot,
                        monitor_disable_slot: &monitor_disable_slot,
                        language_state: &language_state,
                        driver_hotkey_state: &driver_hotkey_state,
                        tray_state: &tray_state,
                    },
                    true,
                    false,
                );
            }
        });
    }
    if !startup_relaunch_requested && saved.resolution_route == 1 {
        let ui_weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(0), move || {
            if let Some(ui) = ui_weak.upgrade() {
                initialize_driver_modes_at_startup(&ui);
            }
        });
    }

    let _monitor_status_timer = slint::Timer::default();
    let ui_weak = ui.as_weak();
    _monitor_status_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(1200),
        move || {
            if let Some(ui) = ui_weak.upgrade() {
                refresh_monitor_panel_async(&ui);
            }
        },
    );
    refresh_monitor_panel_async(&ui);

    // 托盘常驻场景不能依赖“最后一个窗口关闭就退出”的默认模式；
    // close-to-tray 把主窗口隐藏后，事件循环仍必须继续运行，才能接收托盘点击与菜单事件。
    slint::run_event_loop_until_quit()?;

    // 兜底：事件循环结束后确保监控线程被停止（触发还原）。
    if let Some(mut mon) = monitor_slot.borrow_mut().take() {
        mon.stop();
    }

    // 兜底：手动模式若已切换分辨率，退出时切回原分辨率。
    if let Some((w, h)) = saved_res_slot.borrow_mut().take() {
        let _ = display::set_resolution(w, h);
    }

    Ok(())
}

#[cfg(windows)]
fn hotkey_modifiers_from_winit(state: winit::keyboard::ModifiersState) -> HotkeyModifiers {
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
fn hotkey_key_from_winit(event: &winit::event::KeyEvent) -> Option<HotkeyKey> {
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
fn hotkey_key_from_parts(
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
fn driver_hotkey_commit_error_message_key(error: &anyhow::Error) -> &'static str {
    if error
        .downcast_ref::<tray_win::HotkeyUpdateError>()
        .is_some()
    {
        "home.hotkey_registration_failed"
    } else {
        "home.hotkey_persistence_failed"
    }
}

/// UI 上「宽 x 高」形式的分辨率文本（带空格，用于分辨率展示）。
fn spaced_res(w: u32, h: u32) -> SharedString {
    format!("{w} x {h}").into()
}

fn switch_driver_mode_async(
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
                    apply_saved_original(
                        &ui,
                        original,
                        (catalog.target.current_width, catalog.target.current_height),
                    );
                    ui.set_current_res(spaced_res(actual.width, actual.height));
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

fn apply_driver_catalog(ui: &AppWindow, catalog: &DriverModeCatalog) {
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
    ui.set_current_res(spaced_res(
        catalog.target.current_width,
        catalog.target.current_height,
    ));
    if !ui.get_original_mode_available() {
        ui.set_original_res(spaced_res(
            catalog.target.current_width,
            catalog.target.current_height,
        ));
    }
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

fn manual_driver_hotkeys_enabled(ui: &AppWindow) -> bool {
    ui.get_resolution_route() == 1 && ui.get_mode() == 1 && !ui.get_auto_mode()
}

fn replace_registered_driver_hotkeys(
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

fn driver_mode_row_label(ui: &AppWindow, mode_id: &str) -> Option<String> {
    ui.get_driver_mode_rows()
        .iter()
        .find(|row| row.id.as_str() == mode_id)
        .map(|row| row.label.to_string())
}

fn capture_driver_hotkey(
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

fn cancel_driver_hotkey_edit(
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

fn apply_saved_original(
    ui: &AppWindow,
    original: Option<display::DisplayModeSnapshot>,
    fallback: (u32, u32),
) {
    match original {
        Some(original) => {
            ui.set_original_mode_available(true);
            ui.set_original_res(spaced_res(original.width, original.height));
        }
        None => {
            ui.set_original_mode_available(false);
            ui.set_original_res(spaced_res(fallback.0, fallback.1));
        }
    }
}

fn report_driver_mode_error(ui: &AppWindow, key: &str, error: &anyhow::Error) {
    let message = tr(ui, key, [format!("{error:#}")]);
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

/// 创建驱动分辨率失败的上报：CTCalc 拒绝走类型化错误的本地化引导，
/// 其余失败保持原始错误链。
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

fn set_driver_target_loading(ui: &AppWindow) {
    ui.set_driver_target_error(false);
    ui.set_driver_target_text(t(ui, "home.driver_target_unknown").into());
}

fn report_driver_mode_refresh_error(ui: &AppWindow, error: &anyhow::Error) {
    ui.set_driver_target_error(true);
    ui.set_driver_target_text(t(ui, "home.driver_target_failed").into());
    report_driver_mode_error(ui, "runtime.driver_modes_refresh_failed", error);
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

fn load_driver_mode_snapshot() -> anyhow::Result<(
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

/// 配置期多显示器提示所需的 present Monitor 数量。
///
/// 这是提示层数据：读取失败时返回 `None` 并隐藏提示；自动模式的权威校验
/// （全部 started 且 disableable）仍在开启周期开始时以真实错误上报。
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

fn refresh_monitor_panel_async(ui: &AppWindow) {
    if ui.get_resolution_route() != 1
        || ui.get_driver_mode_busy()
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

fn multi_monitor_hint_visible(monitor_count: Option<usize>) -> bool {
    monitor_count.is_some_and(|count| count >= 2)
}

fn apply_multi_monitor_hint(ui: &AppWindow, monitor_count: Option<usize>) {
    ui.set_monitor_auto_multi_monitor_detected(multi_monitor_hint_visible(monitor_count));
    if let Some(count) = monitor_count {
        ui.set_monitor_auto_monitor_count_text(count.to_string().into());
    }
}

fn initialize_driver_modes_at_startup(ui: &AppWindow) {
    if ui.get_resolution_route() != 1 || ui.get_driver_mode_busy() {
        return;
    }
    set_driver_target_loading(ui);
    ui.set_driver_mode_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = load_startup_driver_mode_snapshot();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_driver_mode_busy(false);
            if ui.get_resolution_route() != 1 {
                return;
            }
            match result {
                Ok((catalog, original, monitor_count)) => {
                    apply_driver_catalog(&ui, &catalog);
                    apply_saved_original(
                        &ui,
                        original,
                        (catalog.target.current_width, catalog.target.current_height),
                    );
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

fn refresh_monitor_auto_page_async(ui: &AppWindow) {
    if ui.get_resolution_route() != 1
        || ui.get_auto_mode()
        || ui.get_auto_configuring()
        || ui.get_driver_mode_busy()
    {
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
                    apply_saved_original(
                        &ui,
                        original,
                        (catalog.target.current_width, catalog.target.current_height),
                    );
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

fn refresh_driver_modes_async(ui: &AppWindow, notify: bool) {
    if ui.get_resolution_route() != 1 || ui.get_driver_mode_busy() || ui.get_auto_mode() {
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
                    apply_saved_original(
                        &ui,
                        original,
                        (catalog.target.current_width, catalog.target.current_height),
                    );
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

/// 自动模式因前置条件不满足而拒绝开启：关掉开关、给出引导提示并记录日志。
fn block_auto_mode(ui: &AppWindow, hint: &str, log: &str) {
    ui.set_auto_mode(false);
    if ui.get_resolution_route() == 1 {
        ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
    }
    ui.set_hint_text(hint.into());
    ui.set_need_dir_hint(true);
    push_log(ui, log);
}

fn region_root(ui: &AppWindow, region: i32) -> PathBuf {
    let value = match region {
        0 => ui.get_config_root_cn(),
        1 => ui.get_config_root_intl(),
        _ => "".into(),
    };
    PathBuf::from(value.to_string())
}

/// UI 区服序号（0=国服 / 1=国际服）→ `GameRegion`。
fn game_region(region: i32) -> vs::process::GameRegion {
    match region {
        1 => vs::process::GameRegion::Intl,
        _ => vs::process::GameRegion::Cn,
    }
}

fn update_region_ini_files(ui: &AppWindow, region: i32, files: &[PathBuf]) {
    match region {
        0 => ui.set_config_ready_cn(!files.is_empty()),
        1 => ui.set_config_ready_intl(!files.is_empty()),
        _ => {}
    }
    if ui.get_config_region() == region {
        set_ini_files(ui, files);
    }
}

fn refresh_ini_files_for_region(ui: &AppWindow, region: i32) -> Vec<PathBuf> {
    let root = region_root(ui, region);
    let files = if root.as_os_str().is_empty() {
        Vec::new()
    } else {
        config::find_ini_files(&root, game_region(region))
    };
    update_region_ini_files(ui, region, &files);
    files
}

fn refresh_all_region_config_status(ui: &AppWindow) -> bool {
    let mut any_ready = false;
    for region in [0, 1] {
        if !refresh_ini_files_for_region(ui, region).is_empty() {
            any_ready = true;
        }
    }
    any_ready
}

fn refresh_auto_mode_after_config_root_changed(
    ui: &AppWindow,
    monitor_slot: &Rc<RefCell<Option<AutoMonitorHandle>>>,
    monitor_disable_slot: &ManualMonitorSlot,
    language_state: &Arc<AtomicI32>,
    driver_hotkey_state: &Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    if ui.get_resolution_route() == 1 {
        save_settings(ui);
        return;
    }
    let runtime = AutoModeRuntime {
        monitor_slot,
        monitor_disable_slot,
        language_state,
        driver_hotkey_state,
        tray_state,
    };
    if refresh_all_region_config_status(ui) {
        set_auto_mode(ui, runtime, false, false);
        set_auto_mode(ui, runtime, true, false);
        push_log(ui, &t(ui, "runtime.path_refreshed"));
    } else {
        set_auto_mode(ui, runtime, false, true);
        push_log(ui, &t(ui, "runtime.all_paths_unavailable"));
    }
}

#[derive(Clone, Copy)]
struct AutoModeRuntime<'a> {
    monitor_slot: &'a Rc<RefCell<Option<AutoMonitorHandle>>>,
    monitor_disable_slot: &'a ManualMonitorSlot,
    language_state: &'a Arc<AtomicI32>,
    driver_hotkey_state: &'a Rc<RefCell<DriverHotkeyRuntime>>,
    tray_state: &'a Rc<RefCell<Option<TrayState>>>,
}

/// 开启 / 关闭自动模式，并把最终状态保存到应用自己的 settings.json。
///
/// `notify` 为 true 时弹屏幕通知（用户手动切换）；为 false 时仅更新面板状态文案，
/// 用于启动时恢复上次会话遗留的自动模式——用户此前已手动开启，无需再次提示。
fn set_auto_mode(ui: &AppWindow, runtime: AutoModeRuntime<'_>, checked: bool, notify: bool) {
    let AutoModeRuntime {
        monitor_slot,
        monitor_disable_slot,
        language_state,
        driver_hotkey_state,
        tray_state,
    } = runtime;
    if checked {
        if ui.get_resolution_route() == 1 {
            match request_monitor_elevation(
                ui_language(ui),
                elevation::ElevationPurpose::AutoMonitor,
            ) {
                Ok(MonitorElevationDecision::Ready) => {}
                Ok(MonitorElevationDecision::Declined) => {
                    ui.set_auto_mode(false);
                    ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                    report_elevation_declined(ui);
                    save_settings(ui);
                    return;
                }
                Ok(MonitorElevationDecision::Relaunched) => {
                    quit_application(monitor_slot, monitor_disable_slot, tray_state);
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
        }

        let finished = monitor_slot
            .borrow()
            .as_ref()
            .is_some_and(AutoMonitorHandle::is_finished);
        if finished {
            if let Some(mut monitor) = monitor_slot.borrow_mut().take() {
                monitor.stop();
            }
        }
        if monitor_slot.borrow().is_some() {
            save_settings(ui);
            return;
        }

        if ui.get_resolution_route() == 0 && !refresh_all_region_config_status(ui) {
            block_auto_mode(
                ui,
                &t(ui, "runtime.auto_mode_block_hint"),
                &t(ui, "runtime.auto_mode_block_log"),
            );
            save_settings(ui);
            return;
        }

        let settings = match current_settings(ui) {
            Ok(settings) => settings,
            Err(e) => {
                ui.set_auto_mode(false);
                if ui.get_resolution_route() == 1 {
                    ui.set_monitor_auto_phase_key("monitor_auto.phase_blocked".into());
                }
                let message = format_validation_failed(ui, &e);
                push_log(ui, &message);
                set_status(ui, &message, ToastKind::Error);
                save_settings(ui);
                return;
            }
        };

        let monitor = if settings.resolution_route == 0 {
            let cfg = MonitorConfig {
                config_root_cn: PathBuf::from(&settings.config_root_cn),
                config_root_intl: PathBuf::from(&settings.config_root_intl),
                width: settings.width,
                height: settings.height,
                poll_interval: Duration::from_millis(settings.poll_interval_ms as u64),
                language: language_state.clone(),
            };
            let ui_weak_cb = ui.as_weak();
            AutoMonitorHandle::Config(Monitor::start(cfg, move |ev| {
                let weak = ui_weak_cb.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| handle_event(&ui, ev));
            }))
        } else {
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
            match MonitorDisableAuto::start(cfg, move |event| {
                let weak = ui_weak_cb.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| handle_monitor_auto_event(&ui, event));
            }) {
                Ok(monitor) => AutoMonitorHandle::MonitorDisabled(monitor),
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
        if ui.get_resolution_route() == 1 {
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

fn request_close(
    ui: &AppWindow,
    monitor_slot: &Rc<RefCell<Option<AutoMonitorHandle>>>,
    monitor_disable_slot: &ManualMonitorSlot,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    if ui.get_close_to_tray() {
        hide_to_tray(ui);
        return;
    }

    quit_application(monitor_slot, monitor_disable_slot, tray_state);
}

fn quit_application(
    monitor_slot: &Rc<RefCell<Option<AutoMonitorHandle>>>,
    monitor_disable_slot: &ManualMonitorSlot,
    tray_state: &Rc<RefCell<Option<TrayState>>>,
) {
    if let Some(mut mon) = monitor_slot.borrow_mut().take() {
        mon.stop();
    }
    if let Some(mut route) = lock_manual_monitor_slot(monitor_disable_slot).take() {
        if let Err(error) = route.restore() {
            log::error!("退出时恢复手动禁用 Monitor 路线失败: {error:#}");
        }
    }
    let _ = tray_state.borrow_mut().take();
    let _ = slint::quit_event_loop();
}

fn hide_to_tray(ui: &AppWindow) {
    ui.set_panel_visible(false);
    let _ = ui.window().hide();
}

fn show_from_tray(ui: &AppWindow) {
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
    /// 用户的「界面过渡动画」设置。winit 后端每轮事件处理结束后据此重新应用动作偏好。
    static UI_ANIMATIONS_ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// 在每轮 winit 事件处理之后重新应用「界面过渡动画」设置。
///
/// winit 后端处理 `Focused(true)` 时会按 Windows「动画效果」重写 `MotionPreference`。
/// `about_to_wait` 在同一批事件全部分发完、进入等待前调用，因此能覆盖该重写，
/// 且不需要在窗口事件钩子里处理焦点事件（那会与激活窗口的那次点击竞争）。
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

/// 把「界面过渡动画」设置应用到 Slint 运行时，并记住它供每轮事件循环重新应用。
///
/// Slint 1.19 起，`.slint` 里的每个 `animate` 都只在 `MotionPreference::NoPreference` 时播放；
/// winit 后端在启动和每次窗口获得焦点时，都会按 Windows「辅助功能 → 视觉效果 → 动画效果」
/// 重写该值。开启本设置时强制为 `NoPreference`（忽略系统开关），关闭时为 `Reduced`。
fn apply_ui_animation_preference(enabled: bool) {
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
        // Property::set 对相同值是空操作，每轮事件循环调用不会触发额外重绘。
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

fn force_full_repaint(window: &slint::Window) {
    // The software renderer uses partial rendering. After the native window was hidden, Windows
    // may discard the backing buffer while its age still looks reusable.
    // take_snapshot() forces Slint's software renderer through RepaintBufferType::NewBuffer
    // and clears the partial-rendering cache before we request the visible redraw.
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
    let width = old_snapshot.width();
    let height = old_snapshot.height();
    if width == 0 || height == 0 {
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
fn restore_main_window(window: &slint::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    let raw = match window.window_handle().window_handle() {
        Ok(handle) => handle.as_raw(),
        Err(_) => return,
    };
    let hwnd = match raw {
        RawWindowHandle::Win32(w) => HWND(w.hwnd.get() as *mut core::ffi::c_void),
        _ => return,
    };

    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
fn restore_main_window(_window: &slint::Window) {}

/// 无边框主窗口的边缘拖拽缩放支持。
///
/// winit 的 `with_resizable(true)` 只为窗口加上 WS_THICKFRAME；由于窗口无标题栏，
/// 系统默认的 WM_NCHITTEST 不会把边缘命中转成可拖拽的缩放区，因此这里给主窗口
/// WndProc 挂一个子类：窗口边缘约 6 逻辑像素内返回对应 HT* 命中码（Windows 随即进入
/// 原生缩放循环），其余区域返回 HTCLIENT 交还 Slint 处理；用户拖拽/移动结束
/// （WM_EXITSIZEMOVE）时在事件循环里回写窗口大小并持久化到设置。
///
/// 该子类只做命中测试与结束通知，不改写窗口样式（WS_* 仍完全由 winit 管理）。
#[cfg(windows)]
fn install_window_resize(ui: &AppWindow) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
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
            // lparam 低 16 位为屏幕 x、高 16 位为屏幕 y（有符号）。
            let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut rect).is_ok() {
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                let px = x - rect.left;
                let py = y - rect.top;
                if px >= 0 && py >= 0 && px < w && py < h {
                    // 缩放带按 DPI 缩放（约 6 逻辑像素），保证 125%/150% 缩放下可抓取。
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
            // 窗口外或取不到矩形：交给默认命中测试（HTNOWHERE 等）。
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

    // 主窗口 HWND：winit 原生窗口在事件循环里才实体化，调用方须在 UI 线程执行。
    let raw = match ui.window().window_handle().window_handle() {
        Ok(handle) => handle.as_raw(),
        Err(_) => return,
    };
    let hwnd = match raw {
        RawWindowHandle::Win32(w) => HWND(w.hwnd.get() as *mut core::ffi::c_void),
        _ => return,
    };

    // 拖拽/移动结束后，在事件循环里回写窗口大小并持久化（仅在尺寸实际变化时）。
    // 每次调用克隆 Weak：外层闭包需保持 Fn（可多次触发），不能把 Weak 移进内层闭包。
    let ui_weak = ui.as_weak();
    let on_done = move || {
        let weak = ui_weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                // Window::size() 返回物理像素，先按 scale 还原为逻辑尺寸再回写。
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
fn initialize_tray(
    ui: &AppWindow,
    tray_state: Rc<RefCell<Option<TrayState>>>,
    monitor_slot: Rc<RefCell<Option<AutoMonitorHandle>>>,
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
    let tray_state_for_events = tray_state.clone();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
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
fn initialize_tray(
    _ui: &AppWindow,
    _tray_state: Rc<RefCell<Option<TrayState>>>,
    _monitor_slot: Rc<RefCell<Option<AutoMonitorHandle>>>,
    _monitor_disable_slot: ManualMonitorSlot,
) -> anyhow::Result<()> {
    anyhow::bail!("托盘功能仅支持 Windows");
}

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

/// 把检测到的 ini 文件列表写入 UI。
fn set_ini_files(ui: &AppWindow, files: &[PathBuf]) {
    let model: Vec<SharedString> = files
        .iter()
        .map(|p| SharedString::from(p.display().to_string()))
        .collect();
    ui.set_ini_files(ModelRc::new(VecModel::from(model)));
}

fn config_region_name(ui: &AppWindow, region: i32) -> String {
    match region {
        0 => t(ui, "region.cn"),
        1 => t(ui, "region.intl"),
        _ => t(ui, "region.current"),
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

fn format_runtime_log_line(entry: &RuntimeLogEntry) -> String {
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

/// 向日志区追加一行（最新的在最上方），并同步到终端日志。
fn push_log(ui: &AppWindow, msg: &str) {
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

#[cfg(test)]
mod runtime_log_ui_tests {
    use super::{format_runtime_log_line, RuntimeLogEntry};
    use log::Level;

    #[test]
    fn warning_line_includes_level_and_timestamp() {
        let line = format_runtime_log_line(&RuntimeLogEntry {
            timestamp: "14:30:00".to_string(),
            level: Level::Warn,
            message: "driver unavailable".to_string(),
        });

        assert_eq!(line, "[14:30:00] [WARN] driver unavailable\n");
    }

    #[test]
    fn info_line_keeps_the_existing_compact_format() {
        let line = format_runtime_log_line(&RuntimeLogEntry {
            timestamp: "14:30:01".to_string(),
            level: Level::Info,
            message: "application started".to_string(),
        });

        assert_eq!(line, "[14:30:01] application started\n");
    }
}

#[cfg(test)]
mod multi_monitor_hint_tests {
    use super::multi_monitor_hint_visible;

    #[test]
    fn hint_is_hidden_below_two_or_without_a_count() {
        assert!(!multi_monitor_hint_visible(None));
        assert!(!multi_monitor_hint_visible(Some(0)));
        assert!(!multi_monitor_hint_visible(Some(1)));
    }

    #[test]
    fn hint_is_visible_from_two_monitors_on() {
        assert!(multi_monitor_hint_visible(Some(2)));
        assert!(multi_monitor_hint_visible(Some(4)));
    }
}

#[cfg(test)]
mod driver_mode_message_tests {
    use super::{create_driver_modes_message, delete_driver_mode_message};
    use vs::driver_modes::{
        CreateModeOutcome, CreateModeResultItem, DeleteModeOutcome, DriverModeDetails,
    };
    use vs::i18n::Language;

    fn item(
        width: u32,
        height: u32,
        refresh_hz: u32,
        outcome: CreateModeOutcome,
    ) -> CreateModeResultItem {
        CreateModeResultItem {
            mode: DriverModeDetails::new(width, height, format!("{refresh_hz} Hz")),
            outcome,
        }
    }

    #[test]
    fn created_mode_message_names_resolution_and_refresh_rate() {
        let message = create_driver_modes_message(
            Language::ZhCn,
            &[item(1440, 1080, 240, CreateModeOutcome::Created)],
        );

        assert_eq!(message, "已创建分辨率：1440×1080 · 240 Hz。");
        assert!(!message.contains("1 个"));
        assert!(!message.contains("custom mode"));
    }

    #[test]
    fn unpublished_nvapi_mode_message_explains_control_panel_step() {
        let message = create_driver_modes_message(
            Language::ZhCn,
            &[item(
                1440,
                1080,
                240,
                CreateModeOutcome::CreatedWindowsUnpublished,
            )],
        );

        assert_eq!(
            message,
            "已保存分辨率但 Windows 尚未发布：1440×1080 · 240 Hz。请在 NVIDIA Control Panel 的“更改分辨率 -> 自定义”中测试并保存，然后刷新 ValStretch。"
        );
    }

    #[test]
    fn batch_message_names_every_mode_and_its_outcome() {
        let message = create_driver_modes_message(
            Language::ZhCn,
            &[
                item(1440, 1080, 240, CreateModeOutcome::Created),
                item(1280, 960, 144, CreateModeOutcome::ExistingModeRegistered),
                item(1920, 1440, 165, CreateModeOutcome::AlreadyRegistered),
            ],
        );

        assert_eq!(
            message,
            "已创建分辨率：1440×1080 · 240 Hz。 已添加驱动已有分辨率：1280×960 · 144 Hz。 以下分辨率已经添加过了：1920×1440 · 165 Hz。"
        );
    }

    #[test]
    fn deleted_mode_message_names_resolution_and_refresh_rate() {
        let mode = DriverModeDetails::new(1440, 1080, "240 Hz".to_string());

        let deleted = delete_driver_mode_message(
            Language::ZhCn,
            &mode,
            DeleteModeOutcome::DriverCustomModeDeleted,
        );
        let unregistered = delete_driver_mode_message(
            Language::ZhCn,
            &mode,
            DeleteModeOutcome::ExistingModeUnregistered,
        );

        assert_eq!(deleted, "已从驱动删除分辨率：1440×1080 · 240 Hz。");
        assert_eq!(
            unregistered,
            "已从 ValStretch 列表移除分辨率：1440×1080 · 240 Hz；Windows/NVIDIA 中的该分辨率未删除。"
        );
        assert!(!deleted.contains("custom mode"));
        assert!(!unregistered.contains("custom mode"));
    }

    #[test]
    fn legacy_nvidia_delete_message_warns_about_possible_cache_residue() {
        let mode = DriverModeDetails::new(1440, 1080, "240 Hz".to_string());
        let deleted = delete_driver_mode_message(
            Language::ZhCn,
            &mode,
            DeleteModeOutcome::LegacyNvidiaCatalogDeleted,
        );

        assert!(deleted.contains("1440×1080 · 240 Hz"));
        assert!(deleted.contains("Windows 缩放缓存可能仍保留"));
        assert!(deleted.contains("NVIDIA Control Panel"));
    }

    #[test]
    fn unknown_external_nvidia_delete_message_does_not_claim_a_legacy_record() {
        let mode = DriverModeDetails::new(1440, 1080, "240 Hz".to_string());
        let deleted = delete_driver_mode_message(
            Language::ZhCn,
            &mode,
            DeleteModeOutcome::UnknownNvidiaCatalogDeleted,
        );

        assert!(deleted.contains("来源未知"));
        assert!(deleted.contains("Windows 缩放缓存可能仍保留"));
        assert!(!deleted.contains("旧记录"));
    }
}

#[cfg(test)]
mod icon_button_software_renderer_tests {
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel,
    };
    use slint::platform::{PlatformError, WindowAdapter};
    use slint::{ComponentHandle, PhysicalSize};
    use std::rc::Rc;
    use std::time::Duration;

    const SIDE: usize = 28;

    thread_local! {
        static WINDOW: Rc<MinimalSoftwareWindow> =
            MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    }

    struct TestPlatform;

    impl slint::platform::Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(WINDOW.with(Clone::clone))
        }
    }

    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    struct RgbPixel {
        red: u8,
        green: u8,
        blue: u8,
    }

    impl TargetPixel for RgbPixel {
        fn blend(&mut self, color: PremultipliedRgbaColor) {
            let inverse_alpha = 255u32 - u32::from(color.alpha);
            self.red =
                (u32::from(color.red) + u32::from(self.red) * inverse_alpha / 255).min(255) as u8;
            self.green = (u32::from(color.green) + u32::from(self.green) * inverse_alpha / 255)
                .min(255) as u8;
            self.blue =
                (u32::from(color.blue) + u32::from(self.blue) * inverse_alpha / 255).min(255) as u8;
        }

        fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
            Self { red, green, blue }
        }
    }

    slint::slint! {
        #[edition = "1.19"]
        import { IconButton } from "../ui/components.slint";

        export component SpinningIconProbe inherits Window {
            width: 28px;
            height: 28px;
            background: #11141a;

            IconButton {
                width: 28px;
                height: 28px;
                icon: "\u{E72C}";
                enabled: false;
                spinning: true;
            }
        }

        export component TransparentSnapshotProbe inherits Window {
            width: 28px;
            height: 28px;
            background: transparent;

            Rectangle {
                width: 28px;
                height: 28px;
                border-radius: 8px;
                background: #d94b57;
            }
        }

        export component AnimationProbe inherits Window {
            width: 28px;
            height: 28px;
            in-out property <float> target: 0;
            out property <float> value: root.target;
            animate value { duration: 400ms; }
        }
    }

    fn render(window: &MinimalSoftwareWindow) -> Vec<RgbPixel> {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        let mut pixels = vec![RgbPixel::default(); SIDE * SIDE];
        assert!(window.draw_if_needed(|renderer| {
            renderer.render(pixels.as_mut_slice(), SIDE);
        }));
        pixels
    }

    #[test]
    fn settings_repository_button_is_clickable_left_of_donate() {
        use slint::platform::{PointerEventButton, WindowEvent};
        use slint::{LogicalPosition, LogicalSize, Model};
        use std::cell::RefCell;
        use vs::i18n::{self, Language};

        slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
        let ui = super::AppWindow::new().unwrap();
        ui.on_translate(|language, key, args| {
            let values = args.iter().collect::<Vec<_>>();
            i18n::tr(Language::from_index(language), &key, &values).into()
        });
        ui.set_translations_ready(true);
        let requested = Rc::new(RefCell::new(None));
        let received = requested.clone();
        ui.on_open_url(move |url| *received.borrow_mut() = Some(url));
        ui.show().unwrap();
        let window = ui.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.25 });
        window.set_size(LogicalSize::new(424., 500.));
        let click = |left, top| {
            let position = LogicalPosition::new(left, top);
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        window.take_snapshot().unwrap();
        click(315., 17.);
        slint::platform::update_timers_and_animations();
        window.take_snapshot().unwrap();
        std::thread::sleep(Duration::from_millis(250));
        slint::platform::update_timers_and_animations();
        for (index, language) in Language::ALL.iter().enumerate() {
            ui.set_language(index as i32);
            for scale_factor in [1.0, 1.25, 2.0] {
                window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
                for width in [400., 424.] {
                    window.set_size(LogicalSize::new(width, 500.));
                    window.take_snapshot().unwrap();
                    click(width - 180., 75.);
                    assert_eq!(
                        requested.borrow_mut().take().as_deref(),
                        Some("https://github.com/ZyphrZero/ValStretch"),
                        "repository button was not clickable in {language:?} at {width}px and {scale_factor}x scale"
                    );
                    click(width - 80., 75.);
                    assert!(ui.get_donation_visible());
                    ui.set_donation_visible(false);
                }
            }
        }
    }

    #[test]
    fn software_renderer_animates_spinner_and_preserves_transparent_snapshot_alpha() {
        slint::platform::set_platform(Box::new(TestPlatform))
            .expect("software renderer test platform must be installed exactly once");
        let window = WINDOW.with(Clone::clone);
        window.set_size(PhysicalSize::new(SIDE as u32, SIDE as u32));

        let probe = SpinningIconProbe::new().unwrap();
        probe.show().unwrap();
        let first = render(&window);
        std::thread::sleep(Duration::from_millis(120));
        let second = render(&window);

        let changed_pixels = first
            .iter()
            .zip(&second)
            .filter(|(before, after)| before != after)
            .count();
        assert!(
            changed_pixels >= 8,
            "spinner animation changed only {changed_pixels} software-rendered pixels"
        );

        drop(probe);
        let snapshot_probe = TransparentSnapshotProbe::new().unwrap();
        snapshot_probe.show().unwrap();
        let snapshot = snapshot_probe.window().take_snapshot().unwrap();
        let alpha = |x: usize, y: usize| snapshot.as_slice()[y * SIDE + x].a;

        assert_eq!(
            alpha(0, 0),
            0,
            "rounded transparent corner must stay transparent"
        );
        assert_eq!(
            alpha(SIDE / 2, SIDE / 2),
            u8::MAX,
            "painted client content must remain visible in the theme snapshot"
        );
    }

    /// 模拟 Windows「动画效果」关闭：后端把偏好设为 Reduced 后，开启「界面过渡动画」
    /// 必须让 `animate` 重新逐帧过渡；关闭该设置时过渡立即完成。
    #[test]
    fn ui_animation_setting_overrides_the_system_reduced_motion_preference() {
        use i_slint_core::MotionPreference;

        slint::platform::set_platform(Box::new(TestPlatform))
            .expect("software renderer test platform must be installed exactly once");
        let probe = AnimationProbe::new().unwrap();
        probe.show().unwrap();
        let set_system_preference = |preference| {
            i_slint_core::with_existing_context(|ctx| ctx.set_motion_preference(preference))
                .unwrap();
        };
        let value_shortly_after_switching_to = |target: f32| {
            probe.set_target(target);
            slint::platform::update_timers_and_animations();
            let _ = probe.get_value();
            std::thread::sleep(Duration::from_millis(60));
            slint::platform::update_timers_and_animations();
            probe.get_value()
        };

        set_system_preference(MotionPreference::Reduced);
        assert_eq!(
            value_shortly_after_switching_to(1.0),
            1.0,
            "Reduced motion should skip the transition"
        );

        super::apply_ui_animation_preference(true);
        let animated = value_shortly_after_switching_to(0.0);
        assert!(
            animated > 0.0 && animated < 1.0,
            "enabled interface animations must override Reduced motion, got {animated}"
        );

        std::thread::sleep(Duration::from_millis(450));
        slint::platform::update_timers_and_animations();
        assert_eq!(probe.get_value(), 0.0);

        super::apply_ui_animation_preference(false);
        assert_eq!(
            value_shortly_after_switching_to(1.0),
            1.0,
            "disabled interface animations must complete transitions instantly"
        );
    }
}

#[cfg(test)]
mod scaling_override_tests {
    use super::PendingBoolUpdate;

    #[test]
    fn programmatic_value_is_consumed_exactly_once() {
        let pending = PendingBoolUpdate::default();
        pending.mark(false);

        assert!(pending.consume(false));
        assert!(!pending.consume(false));
    }

    #[test]
    fn mismatched_value_does_not_consume_pending_update() {
        let pending = PendingBoolUpdate::default();
        pending.mark(false);

        assert!(!pending.consume(true));
        assert!(pending.consume(false));
    }
}

#[cfg(all(test, windows))]
mod driver_hotkey_input_tests {
    use super::{
        driver_hotkey_commit_error_message_key, hotkey_key_from_parts, tray_win, HotkeyKey,
    };
    use winit::keyboard::KeyCode;

    #[test]
    fn logical_letter_uses_the_layout_resolved_character() {
        assert_eq!(
            hotkey_key_from_parts(Some("Z"), Some(KeyCode::KeyW)),
            Some(HotkeyKey::Z)
        );
    }

    #[test]
    fn main_row_digit_is_accepted_from_its_physical_code() {
        assert_eq!(
            hotkey_key_from_parts(Some("1"), Some(KeyCode::Digit1)),
            Some(HotkeyKey::Digit1)
        );
    }

    #[test]
    fn numpad_digit_is_not_reinterpreted_as_a_main_row_digit() {
        assert_eq!(
            hotkey_key_from_parts(Some("1"), Some(KeyCode::Numpad1)),
            None
        );
    }

    #[test]
    fn f24_is_accepted_from_its_physical_code() {
        assert_eq!(
            hotkey_key_from_parts(None, Some(KeyCode::F24)),
            Some(HotkeyKey::F24)
        );
    }

    #[test]
    fn punctuation_is_accepted_from_its_physical_oem_code() {
        for (code, expected) in [
            (KeyCode::BracketLeft, HotkeyKey::BracketLeft),
            (KeyCode::Backslash, HotkeyKey::Backslash),
            (KeyCode::Comma, HotkeyKey::Comma),
            (KeyCode::Period, HotkeyKey::Period),
            (KeyCode::Slash, HotkeyKey::Slash),
        ] {
            assert_eq!(hotkey_key_from_parts(None, Some(code)), Some(expected));
        }
    }

    #[test]
    fn contextual_commit_errors_select_the_accurate_message_key() {
        let registration_error = anyhow::Error::new(tray_win::HotkeyUpdateError::TrayUnavailable)
            .context("update registrations");
        let persistence_error =
            anyhow::anyhow!("disk full").context("save failed; registration rollback also failed");

        assert_eq!(
            driver_hotkey_commit_error_message_key(&registration_error),
            "home.hotkey_registration_failed"
        );
        assert_eq!(
            driver_hotkey_commit_error_message_key(&persistence_error),
            "home.hotkey_persistence_failed"
        );
    }
}

fn sync_runtime_text(ui: &AppWindow, tray_state: &Rc<RefCell<Option<TrayState>>>) {
    let status = if ui.get_auto_mode() {
        if ui.get_game_running() {
            t(ui, "runtime.game_running_applied")
        } else {
            t(ui, "runtime.auto_mode_enabled_status")
        }
    } else {
        t(ui, "status.idle")
    };
    set_status_silent(ui, &status, ui.get_toast_type());
    sync_tray_text(ui, tray_state);
}

#[cfg(windows)]
fn sync_tray_text(ui: &AppWindow, tray_state: &Rc<RefCell<Option<TrayState>>>) {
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
        // ModifyMenuW may reset the item's check state while replacing its text.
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
fn sync_tray_text(_ui: &AppWindow, _tray_state: &Rc<RefCell<Option<TrayState>>>) {}

fn tray_auto_mode_toggle_enabled(ui: &AppWindow) -> bool {
    ui.get_resolution_route() == 1
        && ui.get_mode() == 0
        && (ui.get_auto_mode() || (!ui.get_driver_mode_busy() && !ui.get_auto_configuring()))
}

fn format_auto_detected_existing(ui: &AppWindow, region: i32, count: usize) -> String {
    tr(
        ui,
        "runtime.auto_detected_existing",
        [config_region_name(ui, region), count.to_string()],
    )
}

fn format_auto_configuring(ui: &AppWindow, region_name: &str) -> String {
    tr(ui, "runtime.auto_configuring", [region_name])
}

fn format_auto_configure_no_files(ui: &AppWindow, region_name: &str) -> String {
    tr(ui, "runtime.auto_configure_no_files", [region_name])
}

fn format_auto_configure_done(ui: &AppWindow, region_name: &str, count: usize) -> String {
    tr(
        ui,
        "runtime.auto_configure_done",
        [region_name.to_string(), count.to_string()],
    )
}

fn format_auto_configure_not_found(ui: &AppWindow, region_name: &str) -> String {
    tr(ui, "runtime.auto_configure_not_found", [region_name])
}

fn format_region_switched_found(ui: &AppWindow, count: usize) -> String {
    tr(ui, "runtime.region_switched_found", [count.to_string()])
}

fn format_validation_failed(ui: &AppWindow, err: &anyhow::Error) -> String {
    let detail = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<SettingsValidationError>())
        .map(|validation| tr(ui, validation.i18n_key(), validation.i18n_args()))
        .unwrap_or_else(|| format!("{err:#}"));

    tr(ui, "runtime.validation_failed", [detail])
}

fn format_write_failed(ui: &AppWindow, err: &anyhow::Error) -> String {
    let detail = config::format_config_error_for_user(err).unwrap_or_else(|| format!("{err:#}"));
    tr(ui, "runtime.write_failed", [detail])
}

fn format_apply_config_done(
    ui: &AppWindow,
    width: u32,
    height: u32,
    ok: usize,
    total: usize,
) -> String {
    tr(
        ui,
        "runtime.apply_config_done",
        [
            width.to_string(),
            height.to_string(),
            ok.to_string(),
            total.to_string(),
        ],
    )
}

fn format_resolution_switched(ui: &AppWindow, width: u32, height: u32) -> String {
    tr(
        ui,
        "runtime.resolution_switched",
        [width.to_string(), height.to_string()],
    )
}

fn format_resolution_switch_failed(ui: &AppWindow, err: impl std::fmt::Display) -> String {
    tr(ui, "runtime.resolution_switch_failed", [err.to_string()])
}

fn format_scaling_applied(ui: &AppWindow, targets: usize) -> String {
    tr(ui, "runtime.scaling_applied", [targets.to_string()])
}

fn format_scaling_failed(ui: &AppWindow, err: impl std::fmt::Display) -> String {
    tr(ui, "runtime.scaling_failed", [err.to_string()])
}

fn format_scaling_warning(ui: &AppWindow, err: impl std::fmt::Display) -> String {
    tr(ui, "runtime.scaling_warning", [err.to_string()])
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

fn format_restore_failed(ui: &AppWindow, err: &anyhow::Error) -> String {
    let detail = config::format_config_error_for_user(err).unwrap_or_else(|| format!("{err:#}"));
    tr(ui, "runtime.restore_failed", [detail])
}

fn format_restore_done(ui: &AppWindow, ok: usize, missing: usize) -> String {
    tr(
        ui,
        "runtime.restore_done",
        [ok.to_string(), missing.to_string()],
    )
}

fn format_resolution_restored(ui: &AppWindow, width: u32, height: u32) -> String {
    tr(
        ui,
        "runtime.resolution_restored",
        [width.to_string(), height.to_string()],
    )
}

fn format_resolution_restore_failed(ui: &AppWindow, err: impl std::fmt::Display) -> String {
    tr(ui, "runtime.resolution_restore_failed", [err.to_string()])
}

fn format_monitor_applied(
    ui: &AppWindow,
    region: vs::process::GameRegion,
    files: usize,
    from_res: (u32, u32),
    to_res: (u32, u32),
) -> String {
    let region = game_region_name(ui, region);
    tr(
        ui,
        "runtime.monitor_applied",
        [
            region,
            files.to_string(),
            from_res.0.to_string(),
            from_res.1.to_string(),
            to_res.0.to_string(),
            to_res.1.to_string(),
        ],
    )
}

fn format_monitor_restored(ui: &AppWindow, res: (u32, u32)) -> String {
    tr(
        ui,
        "runtime.monitor_restored",
        [res.0.to_string(), res.1.to_string()],
    )
}

fn format_error_line(ui: &AppWindow, msg: &str) -> String {
    tr(ui, "runtime.error_prefix", [msg])
}

fn game_region_name(ui: &AppWindow, region: vs::process::GameRegion) -> String {
    match region {
        vs::process::GameRegion::Cn => t(ui, "region.cn"),
        vs::process::GameRegion::Intl => t(ui, "region.intl"),
    }
}

/// 把监控事件反映到 UI。
fn handle_event(ui: &AppWindow, ev: MonitorEvent) {
    match ev {
        MonitorEvent::GameRunning(running) => {
            ui.set_game_running(running);
        }
        MonitorEvent::Applied {
            files,
            from_res,
            to_res,
            region,
        } => {
            push_log(
                ui,
                &format_monitor_applied(ui, region, files, from_res, to_res),
            );
            set_status(
                ui,
                &t(ui, "runtime.game_running_applied"),
                ToastKind::Success,
            );
            ui.set_current_res(spaced_res(to_res.0, to_res.1));
            ui.set_original_res(spaced_res(from_res.0, from_res.1));
        }
        MonitorEvent::Restored { res } => {
            push_log(ui, &format_monitor_restored(ui, res));
            set_status(ui, &t(ui, "runtime.restored_waiting"), ToastKind::Success);
            if res.0 > 0 && res.1 > 0 {
                ui.set_current_res(spaced_res(res.0, res.1));
            }
        }
        MonitorEvent::Log(s) => push_log(ui, &s),
        MonitorEvent::Error(s) => {
            push_log(ui, &format_error_line(ui, &s));
            set_status(ui, &s, ToastKind::Error);
        }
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
            original,
            target,
        } => {
            ui.set_monitor_panel_busy(false);
            refresh_monitor_panel_async(ui);
            ui.set_game_running(true);
            ui.set_original_res(spaced_res(original.width, original.height));
            ui.set_current_res(spaced_res(
                target.display_mode.width,
                target.display_mode.height,
            ));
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
            desktop,
            detail,
        } => {
            let key = if matches_target {
                "monitor_auto.phase_active"
            } else {
                "monitor_auto.phase_changed"
            };
            ui.set_monitor_auto_phase_key(key.into());
            ui.set_current_res(
                desktop.map_or_else(|| "—".into(), |mode| spaced_res(mode.width, mode.height)),
            );
            push_log(ui, &detail);
        }
        MonitorDisableAutoEvent::Restored { original } => {
            ui.set_monitor_panel_busy(false);
            refresh_monitor_panel_async(ui);
            ui.set_game_running(false);
            ui.set_current_res(spaced_res(original.width, original.height));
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

/// 把 UI 当前的设置保存到磁盘。
fn save_settings(ui: &AppWindow) {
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

/// 保存设置并同步 Windows 登录任务。系统任务成功后才提交相关设置。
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

fn report_autostart_error(ui: &AppWindow, error: &anyhow::Error) {
    let message = tr(ui, "runtime.autostart_sync_failed", [format!("{error:#}")]);
    push_log(ui, &format_error_line(ui, &message));
    set_status(ui, &message, ToastKind::Error);
}

/// 从 UI 读取应用设置并校验。失败时返回错误，不修正、不回退。
fn current_settings(ui: &AppWindow) -> anyhow::Result<Settings> {
    let resolution_route = ui.get_resolution_route();
    let settings = Settings {
        schema_version: vs::settings::SETTINGS_SCHEMA_VERSION,
        config_root: ui.get_config_root().to_string(),
        config_root_cn: ui.get_config_root_cn().to_string(),
        config_root_intl: ui.get_config_root_intl().to_string(),
        config_region: ui.get_config_region(),
        manual_config_region: ui.get_manual_config_region(),
        monitor_auto_target_mode_id: ui.get_monitor_auto_target_mode_id().to_string(),
        monitor_auto_guide_delay_ms: ui.get_monitor_auto_guide_delay_ms() as u32,
        monitor_auto_modify_cfg: ui.get_monitor_auto_modify_cfg(),
        monitor_auto_window_mode: ui.get_monitor_auto_window_mode(),
        monitor_auto_fill: ui.get_monitor_auto_fill(),
        width: ui.get_target_width() as u32,
        height: ui.get_target_height() as u32,
        resolution_route,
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

#[cfg(windows)]
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 设置状态文案，并在「通知开关」开启时显式触发对应类型的屏幕通知。
///
/// 通知由 Rust 在此显式触发（而非绑定 status-text 的 changed 处理器）——后者经
/// Slint ChangeTracker 异步执行，无法在「启动恢复」等场景按需抑制。
fn set_status(ui: &AppWindow, text: &str, kind: ToastKind) {
    set_status_silent(ui, text, kind);
    if ui.get_notify_enabled() {
        ui.invoke_show_toast(text.into(), kind);
    }
}

fn set_status_for_toggle(ui: &AppWindow, text: &str, kind: ToastKind, notify: bool) {
    if notify {
        set_status(ui, text, kind);
    } else {
        set_status_silent(ui, text, kind);
    }
}

/// 仅更新状态文案与类型，不弹通知（用于启动恢复等无需打扰用户的场景）。
fn set_status_silent(ui: &AppWindow, text: &str, kind: ToastKind) {
    ui.set_toast_type(kind);
    ui.set_status_text(text.into());
}

#[cfg(windows)]
fn run_folder_picker_helper(title: Option<OsString>) -> anyhow::Result<()> {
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

/// 原生文件夹选择对话框。
#[cfg(windows)]
fn browse_folder(ui: &AppWindow) -> Option<String> {
    match pick_folder_in_helper(&t(ui, "runtime.browse_title")) {
        Ok(path) => path,
        Err(e) => {
            log::warn!("文件夹选择 helper 失败: {e:#}");
            None
        }
    }
}

/// 原生文件夹选择对话框。
#[cfg(not(windows))]
fn browse_folder(ui: &AppWindow) -> Option<String> {
    rfd::FileDialog::new()
        .set_title(t(ui, "runtime.browse_title"))
        .pick_folder()
        .map(|p| p.display().to_string())
}

fn open_config_directory(ui: &AppWindow) {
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

fn toast_timeout_remaining(remaining: Duration, elapsed: Duration, hovered: bool) -> Duration {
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

/// 通过 Win32 显示并定位通知窗口（标题 "VS-Toast"）：
/// 置顶、不抢占前台焦点（NOACTIVATE，避免打断游戏）、不进任务栏（TOOLWINDOW）。
/// 该后端下 Slint 的 show()/set_position() 对二级窗口不可靠，故改由此处用 Win32 控制。
#[cfg(windows)]
fn toast_position(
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
fn toast_physical_metrics(dpi: u32, logical_height: f32) -> (i32, i32, i32) {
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

    // 按标题取 HWND（与 hide_toast_win 一致；该窗口虽 no-frame，标题 "VS-Toast" 仍可命中），
    // 避开该后端按 Slint 句柄取二级窗口 HWND 的不稳定。返回 false 让调用方继续轮询。
    let title: Vec<u16> = "VS-Toast"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = match unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
        Ok(hwnd) if !hwnd.0.is_null() => hwnd,
        _ => return false,
    };

    unsafe {
        // 首次 show() 前 Slint 还没有原生窗口，只会返回默认 scale_factor=1.0。
        // 必须等 HWND 就绪后读取实际显示器 DPI，否则 125% 缩放下会把内容裁进 380x64 物理像素。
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
        // 清掉 WS_EX_APPWINDOW（winit 若设置了它，会强制保留任务栏按钮，盖过 NOACTIVATE/
        // TOOLWINDOW），再叠加 NOACTIVATE（不抢焦点）+ TOOLWINDOW（不进任务栏）。
        let want = (WS_EX_NOACTIVATE.0 as isize) | (WS_EX_TOOLWINDOW.0 as isize);
        let new_ex = (ex & !(WS_EX_APPWINDOW.0 as isize)) | want;
        // 样式有变化时先隐藏再重显（配合 SWP_FRAMECHANGED），让外壳重新评估任务栏可见性；
        // 已是目标样式则跳过隐藏，仅重定位 + 置顶，避免连续通知时闪烁。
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

/// 通过 Win32 隐藏通知窗口。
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

#[cfg(all(test, windows))]
mod toast_tests {
    use super::{
        toast_physical_metrics, toast_position, toast_timeout_remaining, ToastWindow, TOAST_HEIGHT,
    };
    use std::time::Duration;

    #[test]
    fn long_errors_expand_the_toast_window_layout() {
        let toast = ToastWindow::new().unwrap();
        toast.set_text("修改配置失败: 国服: 配置文件和所在目录均为只读，无法修改配置；请取消两者的“只读”属性后重试: 文件 D:\\Media\\Games\\ACLOS\\Tencent Games\\VALORANT\\live\\ShooterGame\\Saved\\Config\\WindowsClient\\GameUserSettings.ini；目录 D:\\Media\\Games\\ACLOS\\Tencent Games\\VALORANT\\live\\ShooterGame\\Saved\\Config\\WindowsClient".into());

        assert!(
            toast.get_required_height() >= 96.0 && toast.get_required_height() > TOAST_HEIGHT,
            "wrapped toast height was {}px",
            toast.get_required_height()
        );
        let read_only_height = toast.get_required_height();

        toast.set_text("Monitor 自动模式无法开启: 自动修改 VALORANT 配置失败: 国际服: 自动修改国际服配置失败: 生成 C:\\Users\\Player\\AppData\\Local\\VALORANT\\Saved\\Config\\WindowsClient\\GameUserSettings.ini 的合规配置失败: 缺少目标配置节 [/Script/ShooterGame.ShooterGameUserSettings]。不要手工添加该配置节；请完全退出 VALORANT 和 Riot Client，将当前 GameUserSettings.ini 重命名为 GameUserSettings.ini.broken 备份。然后启动一次对应区服 VALORANT，进入主界面并保存任意一项游戏设置，再正常退出游戏，等待配置生成完成后重新开启自动模式。".into());
        let generation_guidance_height = toast.get_required_height();
        assert!(
            generation_guidance_height > read_only_height,
            "config generation guidance height was {generation_guidance_height}px, read-only guidance was {read_only_height}px"
        );
        assert_eq!(toast.get_layout_height(), generation_guidance_height);

        toast.set_text("刷新驱动模式失败: 主显示器不是可用的 NVIDIA 目标（加载 nvapi64.dll 失败（可能非 NVIDIA 显卡）: 找不到指定的模块。 (0x8007007E) - AMD ADL 初始化失败）".into());
        let required_height = toast.get_required_height();

        assert!(
            required_height >= 96.0,
            "driver refresh toast height was {}px",
            required_height
        );
        assert_eq!(toast.get_layout_height(), required_height);
    }

    #[test]
    fn first_toast_uses_native_window_dpi() {
        assert_eq!(toast_physical_metrics(120, 76.0), (525, 95, 30));
    }

    #[test]
    fn top_center_position_uses_scaled_toast_size() {
        let (w, h, margin) = toast_physical_metrics(120, 76.0);
        let work_area = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1400,
        };
        assert_eq!(toast_position(4, work_area, w, h, margin), (1017, 30));
    }

    #[test]
    fn wrapped_toast_uses_its_dynamic_height() {
        assert_eq!(toast_physical_metrics(120, 96.0), (525, 120, 30));
    }

    #[test]
    fn hovering_pauses_the_remaining_timeout() {
        let remaining = Duration::from_secs(3);
        let elapsed = Duration::from_secs(1);

        assert_eq!(toast_timeout_remaining(remaining, elapsed, true), remaining);
        assert_eq!(
            toast_timeout_remaining(remaining, elapsed, false),
            Duration::from_secs(2)
        );
    }
}

/// 设置窗口任务栏 / Alt+Tab 图标：从 exe 内嵌资源（资源 ID 1，由 build.rs 经
/// embed-resource 嵌入 assets/logo/valorant.ico）加载 HICON，经 WM_SETICON 应用到窗口。
/// winit 的原生窗口要到事件循环里才实体化，故除启动时调用外，另由 50ms 延时线程补一次。
#[cfg(windows)]
fn set_window_icon(window: &slint::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON,
        LR_DEFAULTCOLOR, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
    };

    let raw = match window.window_handle().window_handle() {
        Ok(handle) => handle.as_raw(),
        Err(_) => return,
    };
    let hwnd = match raw {
        RawWindowHandle::Win32(w) => HWND(w.hwnd.get() as *mut core::ffi::c_void),
        _ => return,
    };

    unsafe {
        // 本进程（exe）模块句柄：图标资源就在其中。
        let Ok(module) = GetModuleHandleW(PCWSTR::null()) else {
            return;
        };
        let hinst = HINSTANCE(module.0);
        let (cx_big, cy_big) = (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
        let (cx_small, cy_small) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));

        // MAKEINTRESOURCEW(1)：把资源序号 1 编码为 PCWSTR（指针值 = 1，非真实字符串）。
        let res = PCWSTR(std::ptr::without_provenance(1));
        // ICON_BIG：Alt+Tab / 大图标；ICON_SMALL：任务栏。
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
fn set_window_icon(_window: &slint::Window) {}
