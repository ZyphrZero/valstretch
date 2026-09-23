//! 原生 Win32 系统托盘实现（不依赖 tray-icon / muda）。
//!
//! 在专用线程上创建一个 message-only 窗口，经 `Shell_NotifyIconW` 注册托盘图标，
//! wndproc 处理鼠标回调与弹出菜单，把用户意图（切换显示、显示、自动模式、退出）通过
//! mpsc channel 投递回主线程消费。
//!
//! 关键：`NOTIFYICONDATAW.cbSize` 必须显式设为 `sizeof`——这是上游 tray-icon 至今
//! 未修复的缺陷（其源码用 `..mem::zeroed()` 导致 cbSize=0，违反 `Shell_NotifyIconW`
//! 契约，图标加不上）。本实现直接正确设置，把那份本地 vendor 补丁永久内化。

#![cfg(windows)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuItem, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, EnableMenuItem, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    LoadImageW, ModifyMenuW, PostMessageW, PostThreadMessageW, RegisterClassExW,
    RegisterWindowMessageW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu,
    TranslateMessage, GWLP_USERDATA, HICON, HMENU, HWND_MESSAGE, IMAGE_ICON, LR_DEFAULTCOLOR,
    MF_BYCOMMAND, MF_CHECKED, MF_ENABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    TPM_BOTTOMALIGN, TPM_RIGHTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND,
    WM_DESTROY, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_NULL, WM_QUIT, WM_RBUTTONUP, WNDCLASSEXW,
};

const TRAY_ADD_MAX_ATTEMPTS: usize = 20;
const TRAY_ADD_RETRY_INTERVAL: Duration = Duration::from_millis(250);

fn retry_tray_add(mut add: impl FnMut() -> bool, mut wait: impl FnMut(Duration)) -> bool {
    for attempt in 0..TRAY_ADD_MAX_ATTEMPTS {
        if add() {
            return true;
        }
        if attempt + 1 < TRAY_ADD_MAX_ATTEMPTS {
            wait(TRAY_ADD_RETRY_INTERVAL);
        }
    }
    false
}

/// 主线程消费的托盘事件。
pub enum TrayEvent {
    /// 左键双击：在显示 / 隐藏主窗口间切换。
    Toggle,
    /// 菜单「显示」。
    Show,
    /// 菜单「自动模式」：仅用于禁用 Monitor 路线。
    ToggleAutoMode,
    /// 菜单「退出」。
    Exit,
    /// 已注册的驱动模式全局快捷键。
    Hotkey(String),
}

/// 交给托盘线程注册的 Win32 全局快捷键。
///
/// `modifiers` 使用 Win32 的 `MOD_ALT` / `MOD_CONTROL` / `MOD_SHIFT` / `MOD_WIN`
/// 位值。可以包含 `MOD_NOREPEAT`；托盘线程会规范化输入并始终启用它。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayHotkeyBinding {
    pub mode_id: String,
    pub modifiers: u32,
    pub virtual_key: u32,
}

/// 事务回滚期间失败的操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyRollbackAction {
    UnregisterNew,
    RestorePrevious,
}

/// 事务回滚失败的具体快捷键与系统错误。
#[derive(Debug)]
pub struct HotkeyRollbackFailure {
    pub action: HotkeyRollbackAction,
    pub binding: TrayHotkeyBinding,
    pub source: std::io::Error,
}

/// 原子更新全局快捷键集合时可能出现的错误。
#[derive(Debug)]
pub enum HotkeyUpdateError {
    EmptyModeId {
        index: usize,
    },
    DuplicateModeId {
        mode_id: String,
    },
    DuplicateCombination {
        first_mode_id: String,
        second_mode_id: String,
        modifiers: u32,
        virtual_key: u32,
    },
    UnsupportedModifiers {
        mode_id: String,
        modifiers: u32,
    },
    UnsupportedVirtualKey {
        mode_id: String,
        virtual_key: u32,
    },
    TooManyBindings {
        count: usize,
    },
    UnregistrationFailed {
        binding: TrayHotkeyBinding,
        source: std::io::Error,
        rollback_failures: Vec<HotkeyRollbackFailure>,
    },
    RegistrationFailed {
        binding: TrayHotkeyBinding,
        source: std::io::Error,
        occupied: bool,
        rollback_failures: Vec<HotkeyRollbackFailure>,
    },
    TrayUnavailable,
}

impl fmt::Display for HotkeyUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyModeId { index } => write!(f, "第 {} 个快捷键的模式 ID 为空", index + 1),
            Self::DuplicateModeId { mode_id } => write!(f, "模式 {mode_id} 配置了多个快捷键"),
            Self::DuplicateCombination {
                first_mode_id,
                second_mode_id,
                modifiers,
                virtual_key,
            } => write!(
                f,
                "模式 {first_mode_id} 与 {second_mode_id} 使用了相同快捷键（modifiers=0x{modifiers:X}, vk=0x{virtual_key:X}）"
            ),
            Self::UnsupportedModifiers { mode_id, modifiers } => write!(
                f,
                "模式 {mode_id} 的快捷键包含不支持的修饰键位（0x{modifiers:X}）"
            ),
            Self::UnsupportedVirtualKey {
                mode_id,
                virtual_key,
            } => write!(
                f,
                "模式 {mode_id} 的快捷键主键不受支持（vk=0x{virtual_key:X}）"
            ),
            Self::TooManyBindings { count } => write!(f, "快捷键数量过多（{count}）"),
            Self::UnregistrationFailed {
                binding,
                source,
                rollback_failures,
            } => write!(
                f,
                "注销模式 {} 的原快捷键失败：{}{}",
                binding.mode_id,
                source,
                rollback_suffix(rollback_failures)
            ),
            Self::RegistrationFailed {
                binding,
                source,
                occupied,
                rollback_failures,
            } => {
                let reason = if *occupied {
                    "快捷键已被 Windows 或其他程序占用"
                } else {
                    "Windows 注册失败"
                };
                write!(
                    f,
                    "模式 {} 的{}：{}{}",
                    binding.mode_id,
                    reason,
                    source,
                    rollback_suffix(rollback_failures)
                )
            }
            Self::TrayUnavailable => write!(f, "托盘线程或其消息窗口已不可用"),
        }
    }
}

impl std::error::Error for HotkeyUpdateError {}

fn rollback_suffix(failures: &[HotkeyRollbackFailure]) -> String {
    if failures.is_empty() {
        String::new()
    } else {
        let details = failures
            .iter()
            .map(|failure| {
                let action = match failure.action {
                    HotkeyRollbackAction::UnregisterNew => "注销新快捷键",
                    HotkeyRollbackAction::RestorePrevious => "恢复原快捷键",
                };
                format!("{action} {}: {}", failure.binding.mode_id, failure.source)
            })
            .collect::<Vec<_>>()
            .join("；");
        format!("；回滚失败：{details}")
    }
}

/// 可改文案的菜单项。
pub enum TrayItem {
    Show,
    AutoMode,
    Exit,
}

const TRAY_CALLBACK_MSG: u32 = 0x8000 + 1; // WM_APP + 1
const TRAY_REPLACE_HOTKEYS_MSG: u32 = 0x8000 + 2; // WM_APP + 2
const TRAY_ICON_ID: u32 = 1;
const HOTKEY_ID_BASE: i32 = 0x4000;
const HOTKEY_ID_LAST: i32 = 0xBFFF;
const ID_SHOW: usize = 1001;
const ID_AUTO_MODE: usize = 1002;
const ID_EXIT: usize = 1003;
const WCLASS: PCWSTR = windows::core::w!("ValStretchTrayClass");

/// wndproc 私有上下文，经 `GWLP_USERDATA` 挂在窗口上。
struct TrayWndCtx {
    tx: Sender<TrayEvent>,
    menu: HMENU,
    hicon: HICON,
    taskbar_created: u32,
    tooltip: Vec<u16>, // 已含结尾 0，供 TaskbarCreated 后重新 NIM_ADD
    hotkeys: Vec<RegisteredHotkey>,
}

#[derive(Clone)]
struct RegisteredHotkey {
    id: i32,
    binding: TrayHotkeyBinding,
}

struct ReplaceHotkeysCommand {
    bindings: Vec<TrayHotkeyBinding>,
    result: Option<Result<(), HotkeyUpdateError>>,
}

/// 主线程持有的托盘句柄。
pub struct WinTray {
    hwnd: HWND,
    menu: HMENU,
    thread_id: u32,
}

impl WinTray {
    /// 创建托盘图标 + 菜单，返回 (句柄, 事件接收端)。
    pub fn new(
        tooltip: &str,
        show_label: &str,
        auto_mode_label: &str,
        exit_label: &str,
    ) -> std::io::Result<(WinTray, Receiver<TrayEvent>)> {
        let (event_tx, event_rx) = mpsc::channel();
        // 线程创建窗口/菜单后，先把 (hwnd, menu, tid) 以 usize 回传给主线程，再进入消息循环。
        // HWND/HMENU 含裸指针非 Send，故只跨线程传递其 usize 表示。
        let (init_tx, init_rx) = mpsc::sync_channel::<std::io::Result<(usize, usize, u32)>>(1);

        let tooltip_wide = widen(tooltip);
        let show_wide = widen(show_label);
        let auto_mode_wide = widen(auto_mode_label);
        let exit_wide = widen(exit_label);

        std::thread::Builder::new()
            .name("valstretch-tray".to_string())
            .spawn(move || {
                tray_main(
                    event_tx,
                    init_tx,
                    tooltip_wide,
                    show_wide,
                    auto_mode_wide,
                    exit_wide,
                );
            })?;

        let (hwnd_ptr, menu_ptr, thread_id) = init_rx
            .recv()
            .map_err(|_| std::io::Error::other("托盘线程未返回句柄"))??;
        let hwnd = HWND(hwnd_ptr as *mut core::ffi::c_void);
        let menu = HMENU(menu_ptr as *mut core::ffi::c_void);

        Ok((
            WinTray {
                hwnd,
                menu,
                thread_id,
            },
            event_rx,
        ))
    }

    /// 主线程调用：i18n 切换时改菜单项文案。
    pub fn set_label(&self, item: TrayItem, text: &str) {
        let id = match item {
            TrayItem::Show => ID_SHOW,
            TrayItem::AutoMode => ID_AUTO_MODE,
            TrayItem::Exit => ID_EXIT,
        };
        let wide = widen(text);
        // HMENU 带内核同步，跨线程 ModifyMenuW 安全。
        unsafe {
            let _ = ModifyMenuW(
                self.menu,
                id as u32,
                MF_BYCOMMAND | MF_STRING,
                id,
                PCWSTR(wide.as_ptr()),
            );
        }
    }

    /// 同步禁用 Monitor 路线自动模式的可用状态与勾选状态。
    pub fn set_auto_mode_state(&self, route_enabled: bool, checked: bool) {
        unsafe {
            let _ = CheckMenuItem(
                self.menu,
                ID_AUTO_MODE as u32,
                (MF_BYCOMMAND | if checked { MF_CHECKED } else { MF_UNCHECKED }).0,
            );
            let _ = EnableMenuItem(
                self.menu,
                ID_AUTO_MODE as u32,
                MF_BYCOMMAND | if route_enabled { MF_ENABLED } else { MF_GRAYED },
            );
        }
    }

    /// 用完整的新集合原子替换当前注册的全局快捷键。
    ///
    /// Windows 注册任意一项失败时，本次已注册的项目会被注销，并恢复调用前的集合。
    /// 返回 `Ok(())` 后才可把绑定写入持久化文件或更新 UI。
    pub fn replace_hotkeys(&self, bindings: &[TrayHotkeyBinding]) -> Result<(), HotkeyUpdateError> {
        let mut command = ReplaceHotkeysCommand {
            bindings: bindings.to_vec(),
            result: None,
        };
        unsafe {
            let _ = SendMessageW(
                self.hwnd,
                TRAY_REPLACE_HOTKEYS_MSG,
                Some(WPARAM(0)),
                Some(LPARAM(
                    (&mut command as *mut ReplaceHotkeysCommand) as isize,
                )),
            );
        }
        command
            .result
            .unwrap_or(Err(HotkeyUpdateError::TrayUnavailable))
    }

    /// 注销当前全部全局快捷键。可用于切换路线或快捷键录入期间临时停用。
    pub fn clear_hotkeys(&self) -> Result<(), HotkeyUpdateError> {
        self.replace_hotkeys(&[])
    }
}

impl Drop for WinTray {
    fn drop(&mut self) {
        unsafe {
            // 立即摘掉图标（任何线程都可调）。
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_ICON_ID;
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);

            // 通知托盘线程退出消息循环，窗口/菜单在创建线程上销毁。
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

fn widen(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 填充 NOTIFYICONDATAW.szTip（[u16; 128]，含结尾 0）。
fn fill_tip(dst: &mut [u16; 128], src: &[u16]) {
    // src 末尾含 0；最多写 127 个字符 + 0。
    let max = src.len().min(127);
    dst[..max].copy_from_slice(&src[..max]);
    dst[max] = 0;
}

fn build_nid(hwnd: HWND, hicon: HICON, tooltip: &[u16]) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = TRAY_CALLBACK_MSG;
    nid.hIcon = hicon;
    fill_tip(&mut nid.szTip, tooltip);
    nid
}

fn validate_hotkeys(bindings: &[TrayHotkeyBinding]) -> Result<(), HotkeyUpdateError> {
    let capacity = (HOTKEY_ID_LAST - HOTKEY_ID_BASE + 1) as usize;
    if bindings.len() > capacity {
        return Err(HotkeyUpdateError::TooManyBindings {
            count: bindings.len(),
        });
    }

    let supported_modifiers = MOD_ALT.0 | MOD_CONTROL.0 | MOD_SHIFT.0 | MOD_WIN.0 | MOD_NOREPEAT.0;
    let mut mode_ids = HashSet::with_capacity(bindings.len());
    let mut combinations = HashMap::with_capacity(bindings.len());
    for (index, binding) in bindings.iter().enumerate() {
        if binding.mode_id.trim().is_empty() {
            return Err(HotkeyUpdateError::EmptyModeId { index });
        }
        if !mode_ids.insert(binding.mode_id.as_str()) {
            return Err(HotkeyUpdateError::DuplicateModeId {
                mode_id: binding.mode_id.clone(),
            });
        }
        if binding.modifiers & !supported_modifiers != 0 {
            return Err(HotkeyUpdateError::UnsupportedModifiers {
                mode_id: binding.mode_id.clone(),
                modifiers: binding.modifiers,
            });
        }
        if !is_supported_virtual_key(binding.virtual_key) {
            return Err(HotkeyUpdateError::UnsupportedVirtualKey {
                mode_id: binding.mode_id.clone(),
                virtual_key: binding.virtual_key,
            });
        }
        let normalized_modifiers = binding.modifiers & !MOD_NOREPEAT.0;
        if let Some(first_mode_id) = combinations.insert(
            (normalized_modifiers, binding.virtual_key),
            binding.mode_id.as_str(),
        ) {
            return Err(HotkeyUpdateError::DuplicateCombination {
                first_mode_id: first_mode_id.to_string(),
                second_mode_id: binding.mode_id.clone(),
                modifiers: normalized_modifiers,
                virtual_key: binding.virtual_key,
            });
        }
    }
    Ok(())
}

fn is_supported_virtual_key(virtual_key: u32) -> bool {
    matches!(
        virtual_key,
        0x30..=0x39 | 0x41..=0x5A | 0x70..=0x87 | 0xBA..=0xC0 | 0xDB..=0xDE
    )
}

fn canonical_registrations(mut bindings: Vec<TrayHotkeyBinding>) -> Vec<RegisteredHotkey> {
    // 列表拖动排序不应仅因传入顺序变化就重分配注册 ID。
    for binding in &mut bindings {
        binding.modifiers &= !MOD_NOREPEAT.0;
    }
    bindings.sort_unstable_by(|left, right| left.mode_id.cmp(&right.mode_id));
    bindings
        .into_iter()
        .enumerate()
        .map(|(index, binding)| RegisteredHotkey {
            id: HOTKEY_ID_BASE + index as i32,
            binding,
        })
        .collect()
}

fn resolve_hotkey_message(
    hotkeys: &[RegisteredHotkey],
    _registration_id: i32,
    message_data: isize,
) -> Option<&TrayHotkeyBinding> {
    // RegisterHotKey IDs are reassigned when the binding set changes. A queued message can
    // therefore carry an old ID, while lParam still identifies the key combination that fired.
    let packed = message_data as u32;
    let modifiers = (packed & 0xFFFF) & !MOD_NOREPEAT.0;
    let virtual_key = (packed >> 16) & 0xFFFF;
    hotkeys
        .iter()
        .map(|hotkey| &hotkey.binding)
        .find(|binding| {
            binding.modifiers & !MOD_NOREPEAT.0 == modifiers && binding.virtual_key == virtual_key
        })
}

unsafe fn register_hotkey(hwnd: HWND, hotkey: &RegisteredHotkey) -> std::io::Result<()> {
    let modifiers = HOT_KEY_MODIFIERS(hotkey.binding.modifiers | MOD_NOREPEAT.0);
    RegisterHotKey(Some(hwnd), hotkey.id, modifiers, hotkey.binding.virtual_key)
        .map_err(windows_error_to_io)
}

unsafe fn unregister_hotkey(hwnd: HWND, hotkey: &RegisteredHotkey) -> std::io::Result<()> {
    UnregisterHotKey(Some(hwnd), hotkey.id).map_err(windows_error_to_io)
}

fn windows_error_to_io(error: windows::core::Error) -> std::io::Error {
    // windows-rs 把 GetLastError 编码为 HRESULT_FROM_WIN32；还原后才能可靠识别 1409。
    let hresult = error.code().0 as u32;
    let raw_code = if hresult & 0xFFFF_0000 == 0x8007_0000 {
        (hresult & 0xFFFF) as i32
    } else {
        error.code().0
    };
    std::io::Error::from_raw_os_error(raw_code)
}

unsafe fn replace_hotkeys_on_thread(
    hwnd: HWND,
    ctx: &mut TrayWndCtx,
    bindings: Vec<TrayHotkeyBinding>,
) -> Result<(), HotkeyUpdateError> {
    validate_hotkeys(&bindings)?;
    let proposed = canonical_registrations(bindings);
    if ctx.hotkeys.len() == proposed.len()
        && ctx
            .hotkeys
            .iter()
            .zip(&proposed)
            .all(|(current, next)| current.binding == next.binding)
    {
        return Ok(());
    }

    let previous = std::mem::take(&mut ctx.hotkeys);
    for (index, hotkey) in previous.iter().enumerate() {
        if let Err(source) = unregister_hotkey(hwnd, hotkey) {
            // 当前及后续项尚未注销；把此前已注销的项目恢复后，保留准确的活动映射。
            let mut active = previous[index..].to_vec();
            let mut rollback_failures = Vec::new();
            for removed in &previous[..index] {
                match register_hotkey(hwnd, removed) {
                    Ok(()) => active.push(removed.clone()),
                    Err(restore_error) => rollback_failures.push(HotkeyRollbackFailure {
                        action: HotkeyRollbackAction::RestorePrevious,
                        binding: removed.binding.clone(),
                        source: restore_error,
                    }),
                }
            }
            active.sort_unstable_by_key(|entry| entry.id);
            ctx.hotkeys = active;
            return Err(HotkeyUpdateError::UnregistrationFailed {
                binding: hotkey.binding.clone(),
                source,
                rollback_failures,
            });
        }
    }

    let mut registered_new = Vec::with_capacity(proposed.len());
    for hotkey in &proposed {
        if let Err(source) = register_hotkey(hwnd, hotkey) {
            let occupied = source.raw_os_error() == Some(1409); // ERROR_HOTKEY_ALREADY_REGISTERED
            let mut rollback_failures = Vec::new();
            let mut active = Vec::new();

            for created in &registered_new {
                if let Err(unregister_error) = unregister_hotkey(hwnd, created) {
                    active.push(created.clone());
                    rollback_failures.push(HotkeyRollbackFailure {
                        action: HotkeyRollbackAction::UnregisterNew,
                        binding: created.binding.clone(),
                        source: unregister_error,
                    });
                }
            }
            for old in &previous {
                match register_hotkey(hwnd, old) {
                    Ok(()) => active.push(old.clone()),
                    Err(restore_error) => rollback_failures.push(HotkeyRollbackFailure {
                        action: HotkeyRollbackAction::RestorePrevious,
                        binding: old.binding.clone(),
                        source: restore_error,
                    }),
                }
            }
            active.sort_unstable_by_key(|entry| entry.id);
            ctx.hotkeys = active;
            return Err(HotkeyUpdateError::RegistrationFailed {
                binding: hotkey.binding.clone(),
                source,
                occupied,
                rollback_failures,
            });
        }
        registered_new.push(hotkey.clone());
    }

    ctx.hotkeys = registered_new;
    Ok(())
}

unsafe fn unregister_all_hotkeys(hwnd: HWND, ctx: &mut TrayWndCtx) {
    for hotkey in &ctx.hotkeys {
        let _ = unregister_hotkey(hwnd, hotkey);
    }
    ctx.hotkeys.clear();
}

/// 托盘线程入口：创建窗口 + 菜单、注册图标、运行消息循环。
fn tray_main(
    event_tx: Sender<TrayEvent>,
    init_tx: mpsc::SyncSender<std::io::Result<(usize, usize, u32)>>,
    tooltip: Vec<u16>,
    show_label: Vec<u16>,
    auto_mode_label: Vec<u16>,
    exit_label: Vec<u16>,
) {
    let result = (|| -> std::io::Result<(HWND, HMENU, u32)> {
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null())
                .map_err(|_| std::io::Error::other("GetModuleHandleW 失败"))?;
            let hinst = HINSTANCE(module.0);

            // 注册窗口类（同进程多次注册无害：失败说明已注册，忽略即可）。
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinst,
                lpszClassName: WCLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            // 菜单（HMENU 可跨线程使用；主线程改文案时直接 ModifyMenuW）。
            let menu =
                CreatePopupMenu().map_err(|_| std::io::Error::other("CreatePopupMenu 失败"))?;
            if AppendMenuW(menu, MF_STRING, ID_SHOW, PCWSTR(show_label.as_ptr())).is_err()
                || AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()).is_err()
                || AppendMenuW(
                    menu,
                    MF_STRING,
                    ID_AUTO_MODE,
                    PCWSTR(auto_mode_label.as_ptr()),
                )
                .is_err()
                || AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()).is_err()
                || AppendMenuW(menu, MF_STRING, ID_EXIT, PCWSTR(exit_label.as_ptr())).is_err()
            {
                let _ = DestroyMenu(menu);
                return Err(std::io::Error::other("AppendMenuW 失败"));
            }

            // 图标：exe 资源 ID 1（与 main.rs set_window_icon 同源）。
            let res = PCWSTR(std::ptr::without_provenance(1)); // MAKEINTRESOURCEW(1)
            let h = LoadImageW(Some(hinst), res, IMAGE_ICON, 0, 0, LR_DEFAULTCOLOR)
                .map_err(|_| std::io::Error::other("LoadImageW 失败"))?;
            let hicon = HICON(h.0);

            // message-only 窗口。
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                WCLASS,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst),
                None,
            )
            .map_err(|_| std::io::Error::other("CreateWindowExW 失败"))?;

            // 挂上下文。
            let taskbar_created = RegisterWindowMessageW(windows::core::w!("TaskbarCreated"));
            let ctx = Box::new(TrayWndCtx {
                tx: event_tx,
                menu,
                hicon,
                taskbar_created,
                tooltip: tooltip.clone(),
                hotkeys: Vec::new(),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);

            // 添加托盘图标。
            let nid = build_nid(hwnd, hicon, &tooltip);
            if !retry_tray_add(
                || Shell_NotifyIconW(NIM_ADD, &nid).as_bool(),
                std::thread::sleep,
            ) {
                let _ = DestroyWindow(hwnd);
                return Err(std::io::Error::other(format!(
                    "Shell_NotifyIconW(NIM_ADD) 连续 {TRAY_ADD_MAX_ATTEMPTS} 次失败。Windows Explorer 托盘可能尚未完成登录初始化，或启动项被系统策略/安全软件限制。请等待桌面和任务栏加载完成后重新启动 ValStretch；若仍失败，请在任务管理器中重启“Windows 资源管理器”，检查安全软件与启动项策略后重试"
                )));
            }

            let tid = GetCurrentThreadId();
            Ok((hwnd, menu, tid))
        }
    })();

    let (hwnd, menu, tid) = match result {
        Ok(v) => v,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };
    // 通知主线程句柄就绪（以 usize 形式跨线程）。
    if init_tx
        .send(Ok((hwnd.0 as usize, menu.0 as usize, tid)))
        .is_err()
    {
        // 主线程已放弃；线程仍会自行运行直到收到 WM_QUIT 退出。
    }

    // 消息循环。GetMessageW 收到 WM_QUIT 返回 0 → 退出。
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        loop {
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // 退出路径：先显式注销快捷键，再在创建线程上销毁窗口并释放 ctx。
        // 图标 NIM_DELETE 已由主线程 Drop 负责。
        if let Some(ctx) = ctx_of(hwnd) {
            unregister_all_hotkeys(hwnd, ctx);
        }
        let _ = DestroyWindow(hwnd);
        let _ = DestroyMenu(menu);
    }
}

unsafe fn ctx_of(hwnd: HWND) -> Option<&'static mut TrayWndCtx> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayWndCtx;
    if p.is_null() {
        None
    } else {
        Some(&mut *p)
    }
}

unsafe fn take_ctx(hwnd: HWND) -> Option<Box<TrayWndCtx>> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayWndCtx;
    if p.is_null() {
        return None;
    }
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    Some(Box::from_raw(p))
}

unsafe extern "system" fn tray_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // TaskbarCreated：explorer 重启后重新添加图标。
    if let Some(ctx) = ctx_of(hwnd) {
        if msg == ctx.taskbar_created && ctx.taskbar_created != 0 {
            let nid = build_nid(hwnd, ctx.hicon, &ctx.tooltip);
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                log::error!(
                    "Windows Explorer 重启后重新注册 ValStretch 托盘图标失败。请等待任务栏恢复后重新启动 ValStretch；若仍失败，请检查系统策略或安全软件是否阻止通知区域图标"
                );
            }
            return LRESULT(0);
        }
    }

    match msg {
        TRAY_REPLACE_HOTKEYS_MSG => {
            let command_ptr = lp.0 as *mut ReplaceHotkeysCommand;
            if !command_ptr.is_null() {
                let command = &mut *command_ptr;
                command.result = Some(match ctx_of(hwnd) {
                    Some(ctx) => {
                        replace_hotkeys_on_thread(hwnd, ctx, std::mem::take(&mut command.bindings))
                    }
                    None => Err(HotkeyUpdateError::TrayUnavailable),
                });
            }
            return LRESULT(0);
        }
        WM_HOTKEY => {
            let registration_id = wp.0 as i32;
            if let Some(ctx) = ctx_of(hwnd) {
                if let Some(binding) = resolve_hotkey_message(&ctx.hotkeys, registration_id, lp.0) {
                    let _ = ctx.tx.send(TrayEvent::Hotkey(binding.mode_id.clone()));
                }
            }
            return LRESULT(0);
        }
        TRAY_CALLBACK_MSG => {
            match lp.0 as u32 {
                WM_LBUTTONDBLCLK => {
                    if let Some(ctx) = ctx_of(hwnd) {
                        let _ = ctx.tx.send(TrayEvent::Toggle);
                    }
                }
                WM_RBUTTONUP => {
                    if let Some(ctx) = ctx_of(hwnd) {
                        // 标准修正：先 SetForegroundWindow，菜单才能在点击别处时正常消失。
                        let _ = SetForegroundWindow(hwnd);
                        let mut pt = POINT::default();
                        if GetCursorPos(&mut pt).is_ok() {
                            let _ = TrackPopupMenu(
                                ctx.menu,
                                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RIGHTALIGN,
                                pt.x,
                                pt.y,
                                Some(0),
                                hwnd,
                                None,
                            );
                        }
                        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                    }
                }
                _ => {}
            }
            return LRESULT(1);
        }
        WM_COMMAND => {
            let id = (wp.0 as u32) & 0xFFFF;
            if let Some(ctx) = ctx_of(hwnd) {
                match id as usize {
                    ID_SHOW => {
                        let _ = ctx.tx.send(TrayEvent::Show);
                    }
                    ID_AUTO_MODE => {
                        let _ = ctx.tx.send(TrayEvent::ToggleAutoMode);
                    }
                    ID_EXIT => {
                        let _ = ctx.tx.send(TrayEvent::Exit);
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            if let Some(mut ctx) = take_ctx(hwnd) {
                // 正常退出已先注销；这里覆盖窗口提前销毁的异常路径。
                unregister_all_hotkeys(hwnd, &mut ctx);
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::{
        is_supported_virtual_key, resolve_hotkey_message, retry_tray_add, RegisteredHotkey,
        TrayHotkeyBinding, HOTKEY_ID_BASE, TRAY_ADD_MAX_ATTEMPTS,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL};

    fn registered(id: i32, mode_id: &str, modifiers: u32, virtual_key: u32) -> RegisteredHotkey {
        RegisteredHotkey {
            id,
            binding: TrayHotkeyBinding {
                mode_id: mode_id.to_owned(),
                modifiers,
                virtual_key,
            },
        }
    }

    fn message_data(modifiers: u32, virtual_key: u32) -> isize {
        ((virtual_key << 16) | (modifiers & 0xFFFF)) as isize
    }

    #[test]
    fn queued_old_id_resolves_an_unchanged_combination_to_its_current_mode() {
        let current = [registered(HOTKEY_ID_BASE, "mode-b", MOD_ALT.0, 0x42)];

        let binding =
            resolve_hotkey_message(&current, HOTKEY_ID_BASE + 1, message_data(MOD_ALT.0, 0x42))
                .expect("the current combination should resolve even when its old ID changed");

        assert_eq!(binding.mode_id, "mode-b");
    }

    #[test]
    fn queued_message_for_a_deleted_combination_is_ignored() {
        let current = [registered(HOTKEY_ID_BASE, "mode-b", MOD_ALT.0, 0x42)];

        assert!(resolve_hotkey_message(
            &current,
            HOTKEY_ID_BASE,
            message_data(MOD_CONTROL.0, 0x41),
        )
        .is_none());
    }

    #[test]
    fn reused_registration_id_cannot_redirect_a_queued_message() {
        let current = [
            registered(HOTKEY_ID_BASE, "mode-b", MOD_ALT.0, 0x42),
            registered(HOTKEY_ID_BASE + 1, "mode-c", MOD_CONTROL.0, 0x43),
        ];

        assert!(resolve_hotkey_message(
            &current,
            HOTKEY_ID_BASE,
            message_data(MOD_CONTROL.0, 0x41),
        )
        .is_none());
    }

    #[test]
    fn common_oem_punctuation_virtual_keys_are_supported() {
        for virtual_key in 0xBA..=0xC0 {
            assert!(is_supported_virtual_key(virtual_key));
        }
        for virtual_key in 0xDB..=0xDE {
            assert!(is_supported_virtual_key(virtual_key));
        }
        assert!(!is_supported_virtual_key(0xC1));
        assert!(!is_supported_virtual_key(0xDA));
    }

    #[test]
    fn tray_add_retries_until_explorer_accepts_the_icon() {
        let mut attempts = 0;
        let mut waits = 0;
        let added = retry_tray_add(
            || {
                attempts += 1;
                attempts == 3
            },
            |_| waits += 1,
        );
        assert!(added);
        assert_eq!(attempts, 3);
        assert_eq!(waits, 2);
    }

    #[test]
    fn tray_add_stops_after_the_bounded_login_retry_window() {
        let mut attempts = 0;
        let mut waits = 0;
        let added = retry_tray_add(
            || {
                attempts += 1;
                false
            },
            |_| waits += 1,
        );
        assert!(!added);
        assert_eq!(attempts, TRAY_ADD_MAX_ATTEMPTS);
        assert_eq!(waits, TRAY_ADD_MAX_ATTEMPTS - 1);
    }
}
