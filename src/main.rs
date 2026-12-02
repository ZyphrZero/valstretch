// 发布版（Windows）不弹出控制台窗口。
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

slint::include_modules!();

mod app;
#[cfg(windows)]
mod tray_win;

fn main() {
    if let Err(error) = app::run() {
        vs::diagnostics::record(
            "startup_failed",
            serde_json::json!({"error_chain": format!("{error:#}")}),
        );
        app::report_startup_error(&format!("{error:#}"));
    }
}
