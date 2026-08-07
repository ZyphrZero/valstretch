use super::{AppWindow, ToastWindow};

/// 只负责把 Rust 运行时对象接到 Slint 窗口，不拥有业务状态或 Monitor 线程。
pub(crate) struct SlintAdapter;

impl SlintAdapter {
    pub(crate) fn initialize_window(
        ui: &AppWindow,
        toast: &ToastWindow,
        icon_font: Option<&'static str>,
    ) {
        if let Some(font) = icon_font {
            ui.set_icon_font(font.into());
            toast.set_icon_font(font.into());
            log::info!("图标字体已选择: {font}");
        } else {
            log::warn!(
                "系统缺少 Segoe Fluent Icons 和 Segoe MDL2 Assets，标题栏与提示图标无法正常显示。请先通过 Windows Update 安装系统更新；若问题仍存在，请以管理员身份运行 sfc /scannow 修复系统字体，重启 Windows 后再启动 ValStretch。"
            );
        }
        ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    }

    pub(crate) fn set_dark_mode(toast: &ToastWindow, enabled: bool) {
        toast.set_dark_mode(enabled);
    }
}
