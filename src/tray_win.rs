//! 原生 Win32 系统托盘实现（不依赖 tray-icon / muda）。
//!
//! 在专用线程上创建一个 message-only 窗口，经 `Shell_NotifyIconW` 注册托盘图标，
//! wndproc 处理鼠标回调与弹出菜单，把用户意图（切换显示 / 显示 / 退出）通过
//! mpsc channel 投递回主线程消费。
//!
//! 关键：`NOTIFYICONDATAW.cbSize` 必须显式设为 `sizeof`——这是上游 tray-icon 至今
//! 未修复的缺陷（其源码用 `..mem::zeroed()` 导致 cbSize=0，违反 `Shell_NotifyIconW`
//! 契约，图标加不上）。本实现直接正确设置，把那份本地 vendor 补丁永久内化。

#![cfg(windows)]

use std::sync::mpsc::{self, Receiver, Sender};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW, HICON, LoadImageW, ModifyMenuW,
    PostMessageW, PostThreadMessageW, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowLongPtrW, TrackPopupMenu, TranslateMessage, GWLP_USERDATA, HMENU, HWND_MESSAGE,
    IMAGE_ICON, LR_DEFAULTCOLOR, MF_BYCOMMAND, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN,
    TPM_RIGHTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_NULL, WM_QUIT, WM_RBUTTONUP, WNDCLASSEXW,
};

/// 主线程消费的托盘事件。
pub enum TrayEvent {
    /// 左键双击：在显示 / 隐藏主窗口间切换。
    Toggle,
    /// 菜单「显示」。
    Show,
    /// 菜单「退出」。
    Exit,
}

/// 可改文案的菜单项。
pub enum TrayItem {
    Show,
    Exit,
}

const TRAY_CALLBACK_MSG: u32 = 0x8000 + 1; // WM_APP + 1
const TRAY_ICON_ID: u32 = 1;
const ID_SHOW: usize = 1001;
const ID_EXIT: usize = 1002;
const WCLASS: PCWSTR = windows::core::w!("ValStretchTrayClass");

/// wndproc 私有上下文，经 `GWLP_USERDATA` 挂在窗口上。
struct TrayWndCtx {
    tx: Sender<TrayEvent>,
    menu: HMENU,
    hicon: HICON,
    taskbar_created: u32,
    tooltip: Vec<u16>, // 已含结尾 0，供 TaskbarCreated 后重新 NIM_ADD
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
        exit_label: &str,
    ) -> std::io::Result<(WinTray, Receiver<TrayEvent>)> {
        let (event_tx, event_rx) = mpsc::channel();
        // 线程创建窗口/菜单后，先把 (hwnd, menu, tid) 以 usize 回传给主线程，再进入消息循环。
        // HWND/HMENU 含裸指针非 Send，故只跨线程传递其 usize 表示。
        let (init_tx, init_rx) = mpsc::sync_channel::<std::io::Result<(usize, usize, u32)>>(1);

        let tooltip_wide = widen(tooltip);
        let show_wide = widen(show_label);
        let exit_wide = widen(exit_label);

        std::thread::Builder::new()
            .name("valstretch-tray".to_string())
            .spawn(move || {
                tray_main(
                    event_tx,
                    init_tx,
                    tooltip_wide,
                    show_wide,
                    exit_wide,
                );
            })?;

        let (hwnd_ptr, menu_ptr, thread_id) = init_rx
            .recv()
            .map_err(|_| std::io::Error::other("托盘线程未返回句柄"))??;
        let hwnd = HWND(hwnd_ptr as *mut core::ffi::c_void);
        let menu = HMENU(menu_ptr as *mut core::ffi::c_void);

        Ok((WinTray { hwnd, menu, thread_id }, event_rx))
    }

    /// 主线程调用：i18n 切换时改菜单项文案。
    pub fn set_label(&self, item: TrayItem, text: &str) {
        let id = match item {
            TrayItem::Show => ID_SHOW,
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

/// 托盘线程入口：创建窗口 + 菜单、注册图标、运行消息循环。
fn tray_main(
    event_tx: Sender<TrayEvent>,
    init_tx: mpsc::SyncSender<std::io::Result<(usize, usize, u32)>>,
    tooltip: Vec<u16>,
    show_label: Vec<u16>,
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
            let menu = CreatePopupMenu()
                .map_err(|_| std::io::Error::other("CreatePopupMenu 失败"))?;
            if AppendMenuW(menu, MF_STRING, ID_SHOW, PCWSTR(show_label.as_ptr())).is_err()
                || AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()).is_err()
                || AppendMenuW(menu, MF_STRING, ID_EXIT, PCWSTR(exit_label.as_ptr())).is_err()
            {
                let _ = DestroyMenu(menu);
                return Err(std::io::Error::other("AppendMenuW 失败"));
            }

            // 图标：exe 资源 ID 1（与 main.rs set_window_icon 同源）。
            let res = PCWSTR(1 as *const u16); // MAKEINTRESOURCEW(1)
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
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);

            // 添加托盘图标。
            let nid = build_nid(hwnd, hicon, &tooltip);
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                let _ = DestroyWindow(hwnd);
                return Err(std::io::Error::other("Shell_NotifyIconW(NIM_ADD) 失败"));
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
        // 退出路径：在创建线程上销毁窗口（→ WM_DESTROY 释放 ctx），再销毁菜单。
        // 图标 NIM_DELETE 已由主线程 Drop 负责。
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

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    // TaskbarCreated：explorer 重启后重新添加图标。
    if let Some(ctx) = ctx_of(hwnd) {
        if msg == ctx.taskbar_created && ctx.taskbar_created != 0 {
            let nid = build_nid(hwnd, ctx.hicon, &ctx.tooltip);
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            return LRESULT(0);
        }
    }

    match msg {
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
                    ID_EXIT => {
                        let _ = ctx.tx.send(TrayEvent::Exit);
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            if take_ctx(hwnd).is_some() {
                // 上下文已释放。
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wp, lp)
}
