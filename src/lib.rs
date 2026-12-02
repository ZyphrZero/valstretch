//! ValStretch —— VALORANT 真实拉伸分辨率工具核心逻辑库。
//!
//! 这里集中放置与界面无关的逻辑，便于单元测试与跨平台编译：
//! - [`config`]   GameUserSettings.ini 的查找/备份/还原/拉伸改写
//! - [`display`]  桌面分辨率读取与切换
//! - [`display_target`] Windows 显示路径、Monitor 设备与 NVIDIA 输出身份探针
//! - [`process`]  VALORANT 进程检测
//! - [`monitor`]  自动监控线程（启动应用、退出还原）
//! - [`runtime_log`] 终端日志与应用内运行日志的统一分发
//! - [`sensitivity`] 鼠标灵敏度换算
//! - [`settings`] 应用设置持久化

pub mod app_paths;
pub mod atomic_file;
pub mod autostart;
pub mod config;
pub mod custom_resolution;
pub mod diagnostics;
pub mod display;
pub mod display_target;
pub mod driver_mode_hotkeys;
pub mod driver_modes;
pub mod elevation;
pub mod i18n;
pub mod legacy_route_recovery;
pub mod manual_display_state;
pub mod monitor;
pub mod monitor_device;
pub mod monitor_disable_auto;
pub mod monitor_disable_route;
mod nvcpl;
pub mod performance;
pub mod process;
pub(crate) mod recovery;
pub mod runtime_log;
pub mod scaling;
pub mod sensitivity;
pub mod settings;

#[cfg(windows)]
pub(crate) mod amd_adl;

#[cfg(windows)]
pub(crate) mod amd_adlx;

#[cfg(windows)]
pub(crate) mod nvapi;

#[cfg(test)]
mod ui_contract_tests {
    use std::sync::LazyLock;

    // Git may check out text as CRLF on Windows, while contract needles use LF.
    fn normalized(source: &str) -> String {
        source.replace("\r\n", "\n")
    }

    static APP_WINDOW: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("../ui/app-window.slint")));
    static COMPONENTS: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("../ui/components.slint")));
    static MAIN: LazyLock<String> = LazyLock::new(|| normalized(include_str!("main.rs")));
    static PERFORMANCE: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("performance.rs")));
    static SETTINGS: LazyLock<String> = LazyLock::new(|| normalized(include_str!("settings.rs")));
    static MONITOR_AUTO: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("monitor_disable_auto.rs")));
    static MONITOR_ROUTE: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("monitor_disable_route.rs")));
    static THEME: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("../ui/theme.slint")));
    static ZH_CN: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("../assets/i18n/zh-CN.toml")));
    static EN: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("../assets/i18n/en.toml")));
    static NVCPL: LazyLock<String> = LazyLock::new(|| normalized(include_str!("nvcpl.rs")));
    static SCALING: LazyLock<String> = LazyLock::new(|| normalized(include_str!("scaling.rs")));
    static CUSTOM_RESOLUTION: LazyLock<String> =
        LazyLock::new(|| normalized(include_str!("custom_resolution.rs")));
    static ELEVATION: LazyLock<String> = LazyLock::new(|| normalized(include_str!("elevation.rs")));

    #[test]
    fn existing_driver_mode_can_be_applied_and_unregistered() {
        assert!(APP_WINDOW.contains("clicked => { root.switch-driver-mode(row.id); }"));
        assert!(APP_WINDOW.contains(
            "if (row.registered-existing) {\n                                                    root.delete-driver-mode(row.id, false);"
        ));
    }

    #[test]
    fn driver_refresh_rates_are_displayed_as_integers() {
        assert!(MAIN.contains("{}x{} @ {:.0} Hz"));
        assert!(!MAIN.contains("{}x{} @ {:.3} Hz"));
    }

    #[test]
    fn driver_mode_actions_are_centered_and_inset_inside_the_row() {
        assert!(APP_WINDOW.contains(
            "padding-left: 4px;\n                                    padding-right: 3px;"
        ));
        assert!(APP_WINDOW.contains(
            "if root.mode == 1 && !root.driver-mode-busy: VerticalLayout {\n                                        alignment: center;\n                                        ActionButton {\n                                            width: 64px;\n                                            btn-height: 26px;\n                                            text: root.t(\"home.apply_mode\");"
        ));
        assert!(APP_WINDOW.contains(
            "if !root.driver-mode-busy: VerticalLayout {\n                                        alignment: center;\n                                        IconButton {\n                                            icon: \"\\u{E74D}\";"
        ));
    }

    #[test]
    fn active_driver_mode_is_derived_from_resolution_and_refresh_rate() {
        assert!(APP_WINDOW.contains("active: bool,"));
        assert!(APP_WINDOW.contains("text: root.t(\"home.active_mode\");"));
        assert!(APP_WINDOW.contains(": (row.active ? Theme.success-bg"));
        assert!(
            APP_WINDOW.contains(": (row.auto-target ? Theme.accent-soft : Theme.surface-raised));")
        );
        assert!(MAIN.contains("active: mode.is_active_on(&catalog.target),"));
        assert_eq!(
            APP_WINDOW
                .matches("enabled: !row.active && !root.monitor-auto-locked;")
                .count(),
            2
        );
    }

    #[test]
    fn driver_modes_support_persisted_drag_reordering() {
        assert!(APP_WINDOW.contains("callback reorder-driver-mode(int, int);"));
        assert!(APP_WINDOW.contains("for row in root.driver-mode-rows: Rectangle"));
        assert!(APP_WINDOW.contains("order-index: int,"));
        assert!(MAIN.contains("row.order_index = index as i32;"));
        assert_eq!(APP_WINDOW.matches("DragHandleDot { x:").count(), 12);
        assert!(APP_WINDOW
            .contains("mouse-cursor: self.enabled ? (self.pressed ? grabbing : grab) : default;"));
        assert!(APP_WINDOW.contains("root.reorder-driver-mode("));
        assert!(MAIN.contains("ui.on_reorder_driver_mode(move |from, to|"));
        assert!(MAIN.contains("driver_modes::save_primary_mode_order(&mode_ids)"));
        assert!(APP_WINDOW.contains("property <length> driver-mode-drag-offset-y: 0px;"));
        assert!(APP_WINDOW.contains("drag-preview := Rectangle {"));
        assert!(APP_WINDOW.contains("property <bool> driver-mode-reorder-settling: false;"));
        assert!(APP_WINDOW.contains("driver-mode-reorder-timer := Timer {"));
        assert!(APP_WINDOW.contains("property <length> reorder-offset-y:"));
        assert!(APP_WINDOW.contains("animate y { duration: 180ms; easing: ease-in-out; }"));
        assert!(APP_WINDOW.contains("root.driver-mode-drag-offset-y = min("));
        assert!(APP_WINDOW.contains("root.driver-mode-drag-pointer-y\n                                                - mode-list-scroll.content-y"));
        assert!(APP_WINDOW.contains("opacity: self.is-drag-source ? 0.24 : 1.0;"));

        let drag_preview = APP_WINDOW
            .split_once("drag-preview := Rectangle {")
            .unwrap()
            .1
            .split_once("// 主页底部弹性留白")
            .unwrap()
            .0;
        assert!(drag_preview.contains("visible: root.driver-mode-drag-source >= 0;"));
        assert!(!drag_preview.contains("animate opacity"));

        let reorder_handler = MAIN
            .split_once("ui.on_reorder_driver_mode(move |from, to| {")
            .unwrap()
            .1
            .split_once("ui.on_create_driver_modes(")
            .unwrap()
            .0;
        assert!(!reorder_handler.contains("Timer::single_shot"));
    }

    #[test]
    fn driver_mode_list_reserves_content_height_for_every_row() {
        let mode_list = APP_WINDOW
            .split_once("mode-list-scroll := ScrollView {")
            .unwrap()
            .1
            .split_once("// 主页底部弹性留白")
            .unwrap()
            .0;

        assert!(mode_list.contains("content-width: self.visible-width;"));
        assert!(mode_list.contains(
            "content-height: max(\n                            self.visible-height,\n                            root.driver-mode-rows.length * root.driver-mode-row-step + 24px,\n                        );"
        ));
        assert!(mode_list.contains("height: mode-list-scroll.content-height;"));
        assert!(mode_list.contains(
            "y: 20px + row.order-index * root.driver-mode-row-step\n                                    + self.reorder-offset-y;"
        ));
        assert!(mode_list.contains(
            "y: 18px + root.driver-mode-drag-source * root.driver-mode-row-step\n                                    + root.driver-mode-drag-offset-y;"
        ));
    }

    #[test]
    fn driver_mode_drag_can_cross_scroll_view_regions() {
        let mode_list = APP_WINDOW
            .split_once("mode-list-scroll := ScrollView {")
            .unwrap()
            .1
            .split_once("// 主页底部弹性留白")
            .unwrap()
            .0;

        assert!(mode_list.contains("mouse-drag-pan-enabled: false;"));
        assert!(mode_list.contains("driver-mode-drag-scroll-timer := Timer {"));
        assert!(mode_list.contains("mode-list-scroll.content-y = min("));
        assert!(mode_list.contains(
            "root.driver-mode-drag-pointer-y\n                                                - mode-list-scroll.content-y"
        ));
    }

    #[test]
    fn driver_modes_expose_fixed_size_global_hotkey_controls_and_editor() {
        assert!(APP_WINDOW.contains("hotkey-label: string,"));
        assert!(APP_WINDOW.contains("hotkey-bound: bool,"));
        assert!(APP_WINDOW.contains("component DriverModeHotkeyButton inherits Rectangle"));
        assert!(APP_WINDOW.contains("width: 28px;\n    height: 28px;"));
        assert!(APP_WINDOW.contains("height: 34px;"));
        assert!(APP_WINDOW.contains("bound: row.hotkey-bound;"));
        assert!(APP_WINDOW.contains("? row.hotkey-label\n                                                : root.t(\"home.set_hotkey\")"));
        assert!(APP_WINDOW.contains("clicked => { root.edit-driver-hotkey(row.id); }"));
        assert!(APP_WINDOW.contains("if root.driver-hotkey-dialog-visible: Dialog"));
        assert!(APP_WINDOW.contains("clicked => { root.save-driver-hotkey(); }"));
        assert!(APP_WINDOW.contains("clicked => { root.clear-driver-hotkey(); }"));
        assert!(APP_WINDOW.contains("clicked => { root.cancel-driver-hotkey(); }"));
        assert!(APP_WINDOW.contains("width: 130px;"));
        assert!(MAIN.contains("hotkey_key_from_winit(event)"));
        assert!(MAIN.contains("TrayEvent::Hotkey(mode_id)"));
    }

    #[test]
    fn driver_mode_hotkeys_are_registered_only_in_the_manual_view() {
        let mode_change = APP_WINDOW
            .split_once("changed mode => {")
            .unwrap()
            .1
            .split_once("// 客户区背景")
            .unwrap()
            .0;
        assert!(mode_change.contains("root.sync-driver-hotkeys();"));

        let predicate = MAIN
            .split_once("fn manual_driver_hotkeys_enabled(ui: &AppWindow) -> bool {")
            .unwrap()
            .1
            .split_once("fn replace_registered_driver_hotkeys(")
            .unwrap()
            .0;
        assert!(predicate.contains("ui.get_resolution_route() == 1"));
        assert!(predicate.contains("ui.get_mode() == 1"));
        assert!(predicate.contains("!ui.get_auto_mode()"));

        let sync = MAIN
            .split_once("ui.on_sync_driver_hotkeys(move || {")
            .unwrap()
            .1
            .split_once("ui.on_remove_deleted_driver_hotkey")
            .unwrap()
            .0;
        assert!(sync.contains("manual_driver_hotkeys_enabled(&ui)"));
        assert!(sync.contains("!ui.get_driver_hotkey_dialog_visible()"));

        let auto_mode = MAIN
            .split_once("fn set_auto_mode(")
            .unwrap()
            .1
            .split_once("fn request_close(")
            .unwrap()
            .0;
        assert!(
            auto_mode
                .matches("manual_driver_hotkeys_enabled(ui)")
                .count()
                >= 2
        );
        assert!(!auto_mode.contains("driver_hotkey_state, tray_state, true"));

        assert!(MAIN.contains("let enabled = manual_driver_hotkeys_enabled(ui);"));
        assert!(MAIN.contains(
            "manual_driver_hotkeys_enabled(ui),\n    ) {\n        report_driver_mode_error"
        ));

        let switch = MAIN
            .split_once("fn switch_driver_mode_async(")
            .unwrap()
            .1
            .split_once("fn refresh_driver_modes_async")
            .unwrap()
            .0;
        assert!(switch.contains("if !manual_driver_hotkeys_enabled(ui)"));
    }

    #[test]
    fn manual_monitor_disable_runs_off_ui_thread_and_rejects_reentry() {
        let handler = MAIN
            .split_once("ui.on_disable_monitors(move || {")
            .unwrap()
            .1
            .split_once("ui.on_enable_monitors")
            .unwrap()
            .0;

        assert!(handler.contains("ui.get_driver_mode_busy()"));
        assert!(handler.contains("std::thread::spawn(move ||"));
        assert!(handler.contains("upgrade_in_event_loop"));
        assert!(handler.contains("format!(\"{error:#}\")"));
    }

    #[test]
    fn manual_display_switch_passes_the_active_monitor_transaction_identity() {
        let switch = MAIN
            .split_once("fn switch_driver_mode_async(")
            .unwrap()
            .1
            .split_once("fn refresh_driver_modes_async")
            .unwrap()
            .0;

        assert!(switch.contains("monitor_disable_slot: &ManualMonitorSlot"));
        assert!(switch.contains("active.journal().transaction_id.clone()"));
        assert!(switch.contains("active_manual_monitor_transaction_id.as_deref()"));
    }

    #[test]
    fn driver_mode_hotkey_tooltip_uses_a_list_level_top_overlay() {
        assert!(APP_WINDOW
            .contains("out property <bool> hovered: hotkey-touch.has-hover && root.enabled;"));
        assert!(APP_WINDOW.contains("callback hover-state-changed(bool);"));
        assert!(APP_WINDOW.contains("driver-mode-tooltip := Rectangle {"));
        assert!(APP_WINDOW
            .contains("width: min(260px, max(72px, tooltip-label.preferred-width + 16px));"));
        assert!(APP_WINDOW.contains("root.driver-mode-tooltip-x - self.width"));
        assert!(APP_WINDOW.contains("tooltip-label := Text {"));
        assert!(APP_WINDOW.contains("font-size: Theme.fs-small;"));
        assert!(APP_WINDOW.contains("+ mode-list-scroll.content-y < self.height + 3px;"));
        assert!(APP_WINDOW.contains(": self.anchor-y - self.height - 3px;"));
        assert!(!APP_WINDOW.contains("y: 216px + 20px"));
        assert!(APP_WINDOW.contains("z: 10000;"));
        let scroll = APP_WINDOW.find("mode-list-scroll := ScrollView {").unwrap();
        let overlay = APP_WINDOW
            .find("driver-mode-tooltip := Rectangle {")
            .unwrap();
        assert!(overlay > scroll);
    }

    #[test]
    fn driver_mode_rows_show_hotkeys_and_hover_ownership_metadata() {
        let rows = APP_WINDOW
            .split_once("for row in root.driver-mode-rows: Rectangle {")
            .unwrap()
            .1
            .split_once("drag-preview := Rectangle {")
            .unwrap()
            .0;
        assert!(rows.contains("text: row.hotkey-bound ? row.hotkey-label : \"\";"));
        assert!(rows.contains("width: 82px;"));
        assert!(rows.contains("mode-label-touch := TouchArea {"));
        assert!(rows.contains("mode-label-text := Text {"));
        assert!(rows.contains("width: min(parent.width, mode-label-text.preferred-width);"));
        assert!(rows.contains(
            "root.driver-mode-tooltip-x = mode-label-cell.x\n                                                        + mode-label-touch.width;"
        ));
        assert!(!rows.contains("+ mode-label-cell.width;"));
        assert!(rows.contains("changed has-hover => {"));
        assert!(rows.contains("root.driver-mode-tooltip-text = row.registered-existing"));
        assert!(!rows.contains(
            "Text {\n                                        text: row.registered-existing"
        ));
        assert!(APP_WINDOW.contains("text: root.driver-mode-drag-hotkey-label;"));
    }

    #[test]
    fn driver_manager_uses_a_taller_window() {
        assert!(APP_WINDOW.contains("? (root.mode == 0 ? 800px : 620px)"));
        assert!(APP_WINDOW.contains("changed driver-manager-visible =>"));
        let initial_height = MAIN
            .split_once("let required_height: f32 = if saved.resolution_route == 1 {")
            .unwrap()
            .1
            .split_once("center_window_on_current_display")
            .unwrap()
            .0;
        assert!(initial_height.contains("if saved.mode == 0 {"));
        assert!(initial_height.contains("800.0"));
        assert!(initial_height.contains("620.0"));
        // 记忆的自定义高度只作为下限：启动高度取「页面所需高度」与记忆值的较大者。
        assert!(MAIN.contains("required_height.max(saved.window_height as f32)"));
    }

    #[test]
    fn main_window_is_400px_wide_and_driver_labels_are_compact() {
        assert!(APP_WINDOW.contains("preferred-width: 400px;"));
        assert!(APP_WINDOW.contains("min-width: 400px;"));
        // 400px 只是默认/最小宽度；用户可拖拽加宽，不再有 max-width 锁定。
        assert!(!APP_WINDOW.contains("max-width: 400px;"));
        assert!(MAIN.contains("const MAIN_WINDOW_WIDTH: f32 = 400.0;"));
        assert!(MAIN.contains("format!(\"{}×{} · {:.0}Hz\""));
        assert!(!MAIN.contains("format!(\"{}x{} · {}\""));
    }

    #[test]
    fn main_window_supports_free_resize_and_remembers_size() {
        // 主窗口允许用户拖拽边缘缩放（WndProc 子类提供边缘命中测试）。
        assert!(MAIN.contains(".with_decorations(false).with_resizable(true)"));
        assert!(MAIN.contains("fn install_window_resize(ui: &AppWindow)"));
        assert!(MAIN.contains("WM_NCHITTEST"));
        assert!(MAIN.contains("WM_EXITSIZEMOVE"));
        assert!(MAIN.contains("CallWindowProcW"));
        // 拖拽结束后回写并持久化窗口大小；启动时按记忆尺寸设置窗口。
        assert!(MAIN.contains("set_window_width"));
        assert!(MAIN.contains("set_window_height"));
        assert!(
            MAIN.contains("let start_width = (saved.window_width as f32).max(MAIN_WINDOW_WIDTH);")
        );
        assert!(MAIN.contains("required_height.max(saved.window_height as f32)"));
        // 页面切换的自动高度以「页面所需高度」为下限，不收回用户自定义的更大尺寸。
        assert!(MAIN.contains("let floor = ui.get_window_height() as f32;"));
        assert!(MAIN.contains("let target = h.max(floor).max(120.0);"));
        // Slint 侧持有用户窗口尺寸属性；设置 schema 含两个窗口尺寸字段。
        assert!(APP_WINDOW.contains("in-out property <int> window-width: 400;"));
        assert!(APP_WINDOW.contains("in-out property <int> window-height: 392;"));
        assert!(SETTINGS.contains("pub window_width: u32,"));
        assert!(SETTINGS.contains("pub window_height: u32,"));
        assert!(SETTINGS.contains("validation.window_width"));
        assert!(SETTINGS.contains("validation.window_height"));
    }

    #[test]
    fn main_window_is_permanently_borderless() {
        assert!(APP_WINDOW.contains("title: \"ValStretch\";"));
        assert!(APP_WINDOW.contains("no-frame: true;"));
        assert!(APP_WINDOW.contains("background: transparent;"));
        assert!(MAIN.contains(".with_decorations(false)"));
        assert!(!APP_WINDOW.contains("borderless-window"));
        assert!(!MAIN.contains("set_main_window_borderless"));
        assert!(!MAIN.contains("set_decorations("));
        assert!(!SETTINGS.contains("pub borderless_window: bool,"));
        assert!(!MAIN.contains("SetWindowRgn("));
        assert!(!MAIN.contains("DwmSetWindowAttribute"));
        assert!(!MAIN.contains("enforce_frameless_window_style"));
    }

    #[test]
    fn settings_support_row_and_about_page_link_to_the_project_repository() {
        assert!(APP_WINDOW.contains("repository-url: \"https://github.com/ZyphrZero/ValStretch\";"));
        let support_row = APP_WINDOW
            .split_once("support-actions := HorizontalLayout {")
            .unwrap()
            .1
            .split_once("AdvancedHintText {")
            .unwrap()
            .0;
        let (before_donate, donate) = support_row.split_once("AdvancedDonateButton {").unwrap();
        let open_repository = "clicked => { root.open-url(root.repository-url); }";
        assert!(before_donate.contains("text: root.t(\"advanced.source_repository\");"));
        assert!(before_donate.contains(open_repository));
        assert!(!support_row.contains("text: root.repository-url;"));
        assert!(donate.contains("root.donation-visible = true;"));
        let about = APP_WINDOW
            .split_once("if root.about-visible: Dialog")
            .unwrap()
            .1;
        assert!(about.contains("root.t(\"about.project_url\")"));
        assert!(about.contains(open_repository));
        assert!(ZH_CN.contains("project_url = \"项目地址\""));
        assert!(EN.contains("project_url = \"Project URL\""));
    }

    #[test]
    fn application_toolbar_always_exposes_borderless_window_controls() {
        assert!(APP_WINDOW.contains("// ===== 应用工具栏 ====="));
        assert!(APP_WINDOW.contains("callback start-window-drag();"));
        assert!(APP_WINDOW.contains("callback minimize-window();"));
        assert!(APP_WINDOW.contains("callback close-window();"));
        assert!(!APP_WINDOW.contains("if root.borderless-window:"));
        assert!(APP_WINDOW.contains("root.start-window-drag();"));
        assert!(APP_WINDOW.contains("root.minimize-window()"));
        assert!(APP_WINDOW.contains("root.close-window()"));
        assert!(MAIN.contains("winit::event::WindowEvent::CloseRequested"));
        assert!(MAIN.contains("ui.on_close_window(move ||"));
        assert!(
            MAIN.contains("request_close(&ui, &monitor_slot, &monitor_disable_slot, &tray_state)")
        );
        assert!(MAIN.contains("return EventResult::PreventDefault;"));
    }

    #[test]
    fn removed_native_mode_has_no_ui_setting_or_runtime_switch() {
        assert!(!APP_WINDOW.contains("borderless-window"));
        assert!(!APP_WINDOW.contains("advanced.borderless_window"));
        assert!(!APP_WINDOW.contains("callback set-borderless-window(bool);"));
        assert!(APP_WINDOW.contains("callback start-window-drag();"));
        assert!(!SETTINGS.contains("pub borderless_window: bool,"));
        assert!(!MAIN.contains("on_set_borderless_window"));
        assert!(!MAIN.contains("set_main_window_borderless"));
        assert!(!ZH_CN.contains("borderless_window"));
        assert!(!ZH_CN.contains("window_style_switch_failed"));
        assert!(MAIN.contains("winit_window.drag_window()"));
        assert!(!MAIN.contains("SetWindowRgn("));
        assert!(!MAIN.contains("DwmSetWindowAttribute"));
        assert!(!MAIN.contains("enforce_frameless_window_style"));
    }

    #[test]
    fn borderless_window_draws_four_rounded_client_corners_in_slint() {
        assert!(APP_WINDOW.contains("background: transparent;"));
        assert!(APP_WINDOW.contains("border-radius: Theme.radius-window;"));
        assert!(APP_WINDOW.contains("// 无边框顶部圆角帽"));
        assert!(APP_WINDOW.contains("// 无边框四角描边"));
        assert!(APP_WINDOW.contains("border-width: 1px;"));
        assert!(APP_WINDOW.contains("border-color: Theme.border-strong;"));
        assert!(COMPONENTS.contains("in property <length> viewport-radius: 0px;"));
        assert!(COMPONENTS.contains("border-radius: root.viewport-radius;"));
        assert_eq!(
            APP_WINDOW
                .matches("viewport-radius: Theme.radius-window;")
                .count(),
            6
        );
        assert!(MAIN.contains("let old_snapshot = match ui.window().take_snapshot()"));
        assert!(!MAIN.contains("fn make_opaque("));
        assert!(!MAIN.contains("SetWindowRgn("));
        assert!(!MAIN.contains("DwmSetWindowAttribute"));
    }

    #[test]
    fn borderless_toolbar_blends_into_the_client_without_a_gray_strip() {
        let toolbar = APP_WINDOW
            .split_once("// ===== 应用工具栏 =====")
            .unwrap()
            .1
            .split_once("// ===== 内容区（带页面切换过渡动画） =====")
            .unwrap()
            .0;

        assert!(toolbar.matches("background: Theme.background;").count() >= 2);
        assert!(!toolbar.contains("background: Theme.border;"));
        assert_eq!(toolbar.matches("background: Theme.surface;").count(), 0);
    }

    #[test]
    fn advanced_settings_scroll_view_locks_content_to_the_viewport_width() {
        let advanced_scroll = APP_WINDOW
            .split_once("                    ScrollView {\n                        width: 100%;\n                        height: 100%;")
            .unwrap()
            .1
            .split_once("                    }\n                }\n\n            }")
            .unwrap()
            .0;

        assert!(advanced_scroll.contains("content-width: self.visible-width;"));
        assert!(advanced_scroll.contains("                        VerticalLayout {\n                            width: parent.width;"));
    }

    #[test]
    fn sensitivity_converter_exposes_aspect_ratio_and_bidirectional_game_modes() {
        assert!(APP_WINDOW.contains("\"16:9 → 4:3\""));
        assert!(APP_WINDOW.contains("\"CS2 → VALORANT\""));
        assert!(APP_WINDOW.contains("\"VALORANT → CS2\""));
        assert!(APP_WINDOW.contains("root.convert-sens(root.sens-input, i);"));
        assert!(APP_WINDOW.contains("root.convert-sens(t, root.sens-conversion);"));
        assert!(MAIN.contains("SensitivityConversion::from_index(conversion_index)"));
    }

    #[test]
    fn sensitivity_converter_reserves_visible_input_and_result_widths() {
        let converter = APP_WINDOW
            .split_once("// ④ 鼠标灵敏度换算")
            .unwrap()
            .1
            .split_once("// 分隔线")
            .unwrap()
            .0;

        assert!(converter.contains("label-font-size: Theme.fs-small;"));
        assert!(converter.contains("sensitivity-value-row := HorizontalLayout"));
        assert!(converter.contains("width: 100%;"));
        assert!(converter.contains("? \"× 0.314286\""));
        assert!(converter.contains(": \"× 3.181818\";"));
        assert_eq!(
            converter
                .matches("width: (parent.width - 86px) / 2;")
                .count(),
            2
        );
        assert!(!converter.contains("alignment: start;"));
    }

    #[test]
    fn scaling_override_row_keeps_its_help_and_toggle_visible_for_long_translations() {
        let row = APP_WINDOW
            .split_once("scaling-override-title-row := HorizontalLayout {")
            .unwrap()
            .1
            .split_once("                            if root.scaling-vendor == 2: VerticalLayout {")
            .unwrap()
            .0;

        let label = row
            .split_once("AdvancedSectionLabel {")
            .unwrap()
            .1
            .split_once("                                    }")
            .unwrap()
            .0;
        assert!(label.contains("overflow: elide;"));
        assert!(!label.contains("horizontal-stretch: 1;"));

        let tips = row.find("scaling-override-tips := Tips {").unwrap();
        let spacer = row.find("Rectangle { horizontal-stretch: 1; }").unwrap();
        let toggle = row.find("ToggleSwitch {").unwrap();
        assert!(tips < spacer && spacer < toggle);
    }

    #[test]
    fn ui_animations_row_keeps_tips_next_to_label_and_persists_the_setting() {
        let row = APP_WINDOW
            .split_once("ui-animations-row := HorizontalLayout {")
            .unwrap()
            .1
            .split_once("                            // ① 分辨率实现路线")
            .unwrap()
            .0;

        let label = row
            .split_once("AdvancedSectionLabel {")
            .unwrap()
            .1
            .split_once("                                    }")
            .unwrap()
            .0;
        assert!(label.contains("text: root.t(\"advanced.ui_animations\");"));
        assert!(label.contains("overflow: elide;"));
        assert!(!label.contains("horizontal-stretch: 1;"));

        let tips = row.find("ui-animations-tips := Tips {").unwrap();
        let spacer = row.find("Rectangle { horizontal-stretch: 1; }").unwrap();
        let toggle = row.find("ToggleSwitch {").unwrap();
        assert!(tips < spacer && spacer < toggle);
        assert!(row.contains("text: root.t(\"advanced.ui_animations_tip\");"));
        assert!(row.contains("popup-x: -ui-animations-tips.x;"));
        assert!(row.contains("popup-width: ui-animations-row.width;"));
        assert!(row.contains("checked <=> root.ui-animations;"));

        assert!(APP_WINDOW.contains("in-out property <bool> ui-animations: true;"));
        assert!(APP_WINDOW.contains(
            "changed ui-animations => {\n        root.ui-animations-changed(root.ui-animations);\n        root.persist-settings();\n    }"
        ));
    }

    /// Slint 1.19 的 winit 后端会在启动和窗口获得焦点时按 Windows「动画效果」重写动作偏好。
    /// 用户设置在启动和切换开关时应用，并由 about_to_wait 在每轮事件处理后重新应用，
    /// 不能放进窗口事件钩子处理 Focused(true)（会与激活窗口的点击竞争）。
    #[test]
    fn ui_animation_preference_is_reapplied_after_the_backend_overrides_it() {
        let set = MAIN
            .split_once("fn set_motion_preference(enabled: bool) {")
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        assert!(set.contains("MotionPreference::NoPreference"));
        assert!(set.contains("MotionPreference::Reduced"));
        assert!(set.contains("ctx.set_motion_preference(preference);"));

        let apply = MAIN
            .split_once("fn apply_ui_animation_preference(enabled: bool) {")
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        assert!(apply.contains("UI_ANIMATIONS_ENABLED.with(|value| value.set(enabled));"));
        assert!(apply.contains("set_motion_preference(enabled);"));

        let handler = MAIN
            .split_once(
                "impl i_slint_backend_winit::CustomApplicationHandler for UiAnimationPreferenceHandler {",
            )
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        assert!(handler.contains("fn about_to_wait("));
        assert!(handler.contains("set_motion_preference(UI_ANIMATIONS_ENABLED.with(Cell::get));"));
        assert!(handler.contains("i_slint_backend_winit::EventResult::Propagate"));
        assert!(MAIN
            .contains(".with_custom_application_handler(Box::new(UiAnimationPreferenceHandler))"));

        assert!(MAIN.contains(
            "ui.set_ui_animations(saved.ui_animations);\n    apply_ui_animation_preference(saved.ui_animations);"
        ));
        assert!(MAIN.contains("ui.on_ui_animations_changed(apply_ui_animation_preference);"));
        assert!(MAIN.contains("ui_animations: ui.get_ui_animations(),"));
    }

    #[test]
    fn focus_activation_does_not_disable_pointer_actions() {
        let window_event_hook = MAIN
            .split_once("ui.window().on_winit_window_event(move |_, event| {")
            .unwrap()
            .1
            .split_once("            EventResult::Propagate\n        });")
            .unwrap()
            .0;

        // Windows reports focus gain before the activating mouse button is released. Starting a
        // driver refresh here sets driver-mode-busy and cancels that same click in Slint.
        assert!(!window_event_hook.contains("WindowEvent::Focused(true)"));
        assert!(!window_event_hook.contains("refresh_driver_modes_async"));
        assert!(MAIN.contains("ui.on_refresh_driver_modes(move || {"));
        assert!(MAIN.contains("refresh_driver_modes_async(&ui, true);"));
    }

    #[test]
    fn hotkey_cleanup_and_keyboard_layout_semantics_match_runtime_contracts() {
        assert!(APP_WINDOW.contains("callback remove-deleted-driver-hotkey(string) -> bool;"));
        assert!(MAIN.contains("let hotkey_cleanup_ok ="));
        assert!(MAIN.contains("if hotkey_cleanup_ok {"));
        assert!(MAIN.contains("KeyEventExtModifierSupplement"));
        assert!(MAIN.contains("event.key_without_modifiers()"));
        assert!(!MAIN.contains("fn hotkey_key_from_winit(code: winit::keyboard::KeyCode)"));
    }

    #[test]
    fn driver_mode_actions_only_expose_creation_and_restoration() {
        let actions = APP_WINDOW
            .split_once("mode-actions-row := HorizontalLayout")
            .unwrap()
            .1
            .split_once("mode-list-scroll := ScrollView")
            .unwrap()
            .0;

        assert!(actions.contains(
            "y: 174px + root.driver-manager-mode-offset + root.monitor-auto-multi-monitor-offset + root.monitor-auto-driver-offset;"
        ));
        assert!(actions.contains("create-modes-button := ActionButton"));
        assert!(actions.contains("restore-mode-button := ActionButton"));
        assert!(actions.matches("horizontal-stretch: 1;").count() >= 2);
        assert!(!actions.contains("adopt-current"));
        assert!(APP_WINDOW.contains(
            "y: 216px + root.driver-manager-mode-offset + root.monitor-auto-multi-monitor-offset + root.monitor-panel-list-offset;"
        ));
        assert!(APP_WINDOW.contains(
            "height: parent.height - 216px - root.driver-manager-mode-offset - root.monitor-auto-multi-monitor-offset - root.monitor-panel-list-offset;"
        ));
        assert!(!APP_WINDOW.contains("adopt-current"));
        assert!(!MAIN.contains("adopt_current"));
        assert!(!ZH_CN.contains("adopt_current"));
        assert!(!ZH_CN.contains("current_display_adopt"));
    }

    #[test]
    fn legacy_auto_route_guides_missing_configs_to_advanced_settings() {
        let blocker = MAIN
            .split_once("fn block_auto_mode(ui: &AppWindow, hint: &str, log: &str) {")
            .unwrap()
            .1
            .split_once("fn region_root(")
            .unwrap()
            .0;
        assert!(blocker.contains("ui.set_need_dir_hint(true);"));
        assert!(blocker.contains(
            "if ui.get_resolution_route() == 1 {\n        ui.set_monitor_auto_phase_key(\"monitor_auto.phase_blocked\".into());"
        ));

        let auto_mode = MAIN
            .split_once("fn set_auto_mode(")
            .unwrap()
            .1
            .split_once("fn request_close(")
            .unwrap()
            .0;
        assert!(auto_mode.contains(
            "if ui.get_resolution_route() == 0 && !refresh_all_region_config_status(ui) {"
        ));
        assert!(!auto_mode.contains("if !refresh_all_region_config_status(ui) {"));

        let directory_hint = APP_WINDOW
            .split_once("if root.need-dir-hint: Dialog")
            .unwrap()
            .1;
        assert!(directory_hint.contains("root.need-dir-hint = false;"));
        assert!(directory_hint.contains("root.advanced-page = true;"));
    }

    #[test]
    fn icon_button_disabled_state_blocks_pointer_input() {
        let icon_button = COMPONENTS
            .split_once("export component IconButton")
            .unwrap()
            .1
            .split_once("export enum ToastKind")
            .unwrap()
            .0;

        assert!(icon_button.contains("in property <bool> enabled: true;"));
        assert!(icon_button.contains("enabled: root.enabled;"));
        assert!(icon_button.contains("mouse-cursor: root.enabled ? pointer : default;"));
    }

    #[test]
    fn numeric_inputs_commit_only_after_editing_finishes() {
        let compact_spin_box = COMPONENTS
            .split_once("export component CompactSpinBox")
            .unwrap()
            .1
            .split_once("export component CompactCheckBox")
            .unwrap()
            .0;

        assert!(compact_spin_box.contains("input-type: InputType.number;"));
        assert!(!compact_spin_box.contains("edited =>"));
        assert!(compact_spin_box.contains(
            "changed has-focus => {\n                    if !self.has-focus {\n                        root.commit-input();"
        ));
        assert!(compact_spin_box
            .contains("value-input.focus();\n                            root.finish-editing();"));
    }

    #[test]
    fn driver_mode_custom_inputs_commit_before_creation_and_on_background_click() {
        assert!(COMPONENTS.contains("public function finish-editing()"));
        assert!(APP_WINDOW.contains("driver-manager-focus := FocusScope {"));
        assert!(APP_WINDOW.contains(
            "clicked => {\n                                driver-manager-focus.focus();\n                            }"
        ));

        for (component, next_component) in [
            (
                "export component ActionButton",
                "export component PresetChip",
            ),
            (
                "export component CompactCheckBox",
                "export component ToggleSwitch",
            ),
            ("export component IconButton", "export enum ToastKind"),
        ] {
            let clickable = COMPONENTS
                .split_once(component)
                .unwrap()
                .1
                .split_once(next_component)
                .unwrap()
                .0;
            assert!(
                clickable.contains("control-focus.focus();"),
                "{component} does not release the active text input"
            );
        }

        let create_handler = APP_WINDOW
            .split_once("create-modes-button := ActionButton")
            .unwrap()
            .1
            .split_once("restore-mode-button := ActionButton")
            .unwrap()
            .0;
        let width_commit = create_handler
            .find("custom-mode-width-input.finish-editing();")
            .unwrap();
        let height_commit = create_handler
            .find("custom-mode-height-input.finish-editing();")
            .unwrap();
        let refresh_commit = create_handler
            .find("custom-mode-refresh-input.finish-editing();")
            .unwrap();
        let create = create_handler.find("root.create-driver-modes(").unwrap();

        assert!(width_commit < height_commit);
        assert!(height_commit < refresh_commit);
        assert!(refresh_commit < create);
    }

    #[test]
    fn driver_mode_custom_row_uses_the_full_width_for_all_inputs() {
        let custom_row = APP_WINDOW
            .split_once("custom-mode-row := HorizontalLayout")
            .unwrap()
            .1
            .split_once("create-modes-button := ActionButton")
            .unwrap()
            .0;

        let row_layout = custom_row.split_once("CompactCheckBox {").unwrap().0;
        assert!(row_layout.contains("spacing: 4px;"));
        assert!(!row_layout.contains("alignment: center;"));
        assert!(custom_row.contains("checked <=> root.custom-mode-selected;"));
        assert!(
            custom_row.contains("enabled: !root.monitor-auto-locked && !root.driver-mode-busy;")
        );
        assert_eq!(custom_row.matches("horizontal-stretch: 1;").count(), 4);
        assert!(custom_row.contains("text: \"@\";"));
        assert!(custom_row.contains("custom-mode-refresh-input := CompactSpinBox"));
        assert!(custom_row.contains("value <=> root.custom-mode-refresh;"));
        assert!(custom_row.contains("minimum: 1;\n                            maximum: 1000;"));
        assert!(custom_row.contains("text: \"Hz\";"));
    }

    #[test]
    fn compact_check_box_centers_its_indicator_and_uses_readable_text() {
        let compact_check_box = COMPONENTS
            .split_once("export component CompactCheckBox")
            .unwrap()
            .1
            .split_once("export component ToggleSwitch")
            .unwrap()
            .0;

        assert!(compact_check_box.contains(
            "indicator-layout := VerticalLayout {\n            width: 16px;\n            alignment: center;"
        ));
        assert!(compact_check_box.contains("font-size: Theme.fs-small;"));
        assert!(!compact_check_box.contains("font-size: Theme.fs-tiny;"));
    }

    #[test]
    fn compact_check_box_has_visible_unchecked_contrast_in_both_themes() {
        let compact_check_box = COMPONENTS
            .split_once("export component CompactCheckBox")
            .unwrap()
            .1
            .split_once("export component ToggleSwitch")
            .unwrap()
            .0;

        assert!(compact_check_box
            .contains("border-color: root.checked ? Theme.accent : Theme.border-highlight;"));
        assert!(compact_check_box
            .contains("background: root.checked ? Theme.accent : Theme.control-inset;"));
        assert!(THEME.contains("out property <color> border-highlight: (#7f8997).mix(#566171, t);"));
        assert!(
            !THEME.contains("out property <color> border-highlight: (#ffffff).mix(#566171, t);")
        );
    }

    #[test]
    fn theme_crossfade_is_brief_and_reuses_one_snapshot_at_120_fps() {
        assert!(
            MAIN.contains("const THEME_CROSSFADE_DURATION: Duration = Duration::from_millis(160);")
        );
        assert!(MAIN.contains("const THEME_CROSSFADE_FRAME: Duration = Duration::from_millis(8);"));
        assert!(APP_WINDOW.contains("in-out property <float> theme-transition-progress: 0.0;"));
        assert!(APP_WINDOW.contains("opacity: 1.0 - root.theme-transition-progress;"));
        assert!(!APP_WINDOW.contains("theme-transition-next-image"));
        assert!(!APP_WINDOW.contains("theme-ripple"));
        assert!(!APP_WINDOW.contains("for band-index in 350: Rectangle {"));

        let animation = MAIN
            .split_once("fn start_theme_crossfade(")
            .unwrap()
            .1
            .split_once("fn stop_theme_transition_timer(")
            .unwrap()
            .0;
        assert_eq!(animation.matches("Image::from_rgba8(").count(), 1);
        assert!(animation.contains("ui.set_theme_transition_progress(eased);"));
        assert!(!MAIN.contains("fn mask_theme_ripple("));

        let timer = animation
            .split_once("timer.start(")
            .unwrap()
            .1
            .split_once("*theme_anim_timer.borrow_mut()")
            .unwrap()
            .0;
        assert!(!timer.contains("set_theme_transition_image"));
    }

    #[test]
    fn startup_display_initialization_retries_before_restoring_monitor_auto_mode() {
        assert!(MAIN.contains("driver_modes::enumerate_primary_modes_after_startup()?"));
        assert!(APP_WINDOW.contains("callback startup-driver-modes-ready();"));
        assert!(MAIN.contains("ui.invoke_startup_driver_modes_ready();"));
        assert!(MAIN.contains("ui.set_driver_target_error(true);"));
        assert!(APP_WINDOW.contains("in-out property <bool> driver-target-error: false;"));
        assert!(APP_WINDOW
            .contains("color: root.driver-target-error ? Theme.danger : Theme.text-secondary;"));
        assert!(
            ZH_CN.contains("driver_target_failed = \"主显示器读取失败，请点击右侧刷新按钮重试\"")
        );

        let startup = MAIN
            .split_once("if startup_auto_mode")
            .unwrap()
            .1
            .split_once("slint::run_event_loop_until_quit()")
            .unwrap()
            .0;
        let initialize = startup
            .find("initialize_driver_modes_at_startup(&ui);")
            .unwrap();
        let immediate_auto_restore = startup.find("set_auto_mode(").unwrap();
        assert!(immediate_auto_restore < initialize);
        assert!(startup.contains("ui.on_startup_driver_modes_ready(move ||"));
    }

    #[test]
    fn monitor_operations_prompt_before_runas_and_wait_for_the_old_instance() {
        assert!(MAIN.contains("request_monitor_elevation("));
        assert!(MAIN.contains("MonitorElevationDecision::Relaunched"));
        assert!(MAIN.contains("SingleInstance::acquire(elevated_restart)"));
        assert!(ELEVATION.contains("ShellExecuteW("));
        assert!(ELEVATION.contains("ELEVATED_RESTART_ARG"));
        assert!(ELEVATION.contains("MessageBoxW("));
    }

    #[test]
    fn display_errors_remain_visible_during_silent_startup() {
        let auto_mode = MAIN
            .split_once("fn set_auto_mode(")
            .unwrap()
            .1
            .split_once("fn request_close(")
            .unwrap()
            .0;
        let enable_failure = auto_mode
            .split_once("Err(error) => {")
            .unwrap()
            .1
            .split_once("return;")
            .unwrap()
            .0;
        assert!(enable_failure.contains("set_status(ui, &message, ToastKind::Error);"));
        assert!(!enable_failure.contains("set_status_for_toggle"));

        let toast_handler = MAIN
            .split_once("ui.on_show_toast(move |msg, kind| {")
            .unwrap()
            .1
            .split_once("toast.on_dismiss")
            .unwrap()
            .0;
        assert!(!toast_handler.contains("display::get_current_resolution()"));
        assert!(toast_handler.contains("show_toast_win(pos, toast_height)"));
        assert!(MAIN.contains("MonitorFromWindow"));
        assert!(MAIN.contains("GetMonitorInfoW"));
    }

    #[test]
    fn kofi_button_does_not_paint_a_rectangular_hover_backdrop() {
        let kofi = APP_WINDOW
            .split_once("if root.donation-method == 2: VerticalLayout")
            .unwrap()
            .1
            .split_once("text: root.donation-url;")
            .unwrap()
            .0;

        assert!(kofi.contains("background: transparent;"));
        assert!(kofi.contains("opacity: kofi-touch.pressed ? 0.82 : 1.0;"));
        assert!(!kofi.contains("Theme.accent-soft"));
        assert!(!kofi.contains("Theme.surface-pressed"));
        assert!(!kofi.contains("clip: true;"));
    }

    #[test]
    fn notification_ui_defaults_to_top_center() {
        assert!(APP_WINDOW.contains("in-out property <int> notify-position: 4;"));
    }

    #[test]
    fn runtime_log_supports_read_only_selection_and_copy() {
        let log_view = COMPONENTS
            .split_once("export component SelectableLogView")
            .unwrap()
            .1
            .split_once("export component Tips")
            .unwrap()
            .0;

        assert!(log_view.contains("log-input := TextInput {"));
        assert!(log_view.contains("read-only: true;"));
        assert!(log_view.contains("single-line: false;"));
        assert!(log_view.contains("selection-background-color: Theme.accent-soft;"));
        assert!(log_view.contains("activated => { log-input.copy(); }"));
        assert!(log_view.contains("activated => { log-input.select-all(); }"));
        assert!(APP_WINDOW.contains("if root.show-log: SelectableLogView {"));
        assert!(APP_WINDOW.contains("text: root.log-text;"));
    }

    #[test]
    fn config_access_errors_keep_full_logs_separate_from_user_status() {
        assert!(MAIN.contains("config::format_config_error_for_user(err)"));
        assert!(MAIN.contains("手动写入 VALORANT 配置失败"));
        assert!(MAIN.contains("手动恢复 VALORANT 配置失败"));
        assert!(MAIN.contains("first_write_failure"));
        assert!(MAIN.contains("first_restore_failure"));
        assert!(MAIN.contains("resolution_switch_failure"));
        assert!(MAIN.contains("resolution_restore_failure"));
        assert!(ZH_CN.contains("write_failed = \"VALORANT 配置未能写入。\\n{0}"));
        assert!(ZH_CN.contains(
            "monitor_auto_config_optional_warning = \"{0}配置未能自动更新，但显示器和分辨率自动流程仍会继续。\\n{1}"
        ));
        assert!(ZH_CN.contains("apply_failed = \"本次自动拉伸未能完成。\\n{0}"));
    }

    #[test]
    fn manual_resolution_restore_keeps_the_retry_target_until_success() {
        let restore = MAIN
            .split_once("ui.on_restore_config")
            .unwrap()
            .1
            .split_once("// ---- 禁用 Monitor 路线")
            .unwrap()
            .0;
        assert!(restore.contains("let original_resolution = *saved_res.borrow();"));
        assert!(restore.contains("*saved_res.borrow_mut() = None;"));
        assert!(!restore.contains("saved_res.borrow_mut().take()"));
    }

    #[test]
    fn runtime_log_exposes_a_button_for_the_application_data_directory() {
        let log_panel = APP_WINDOW
            .split_once("// ④ 运行日志")
            .unwrap()
            .1
            .split_once("// ===== Windows 性能优化二级页面 =====")
            .unwrap()
            .0;
        assert!(log_panel.contains("root.t(\"advanced.open_config_directory\")"));
        assert!(log_panel.contains("root.open-config-directory();"));
        assert!(MAIN.contains("ui.on_open_config_directory(move ||"));
        assert!(MAIN.contains("app_paths::data_dir()"));
    }

    #[test]
    fn toast_icon_uses_the_full_chip_bounds() {
        let toast = COMPONENTS
            .split_once("export component Toast")
            .unwrap()
            .1
            .split_once("// 分段切换控件")
            .unwrap()
            .0;
        let before_icon_text = toast.split_once("text: root.icon;").unwrap().0;
        let icon_text = before_icon_text.rsplit_once("Text {").unwrap().1;

        assert!(icon_text.contains("width: 100%;"));
        assert!(icon_text.contains("height: 100%;"));
    }

    #[test]
    fn toast_text_wraps_and_drives_the_native_window_height() {
        let toast = COMPONENTS
            .split_once("export component Toast")
            .unwrap()
            .1
            .split_once("// 分段切换控件")
            .unwrap()
            .0;

        assert!(toast.contains(
            "out property <length> content-height: max(56px, message-text.preferred-height + 28px);"
        ));
        assert!(toast.contains("content-layout := HorizontalLayout {"));
        assert!(toast.contains("message-layout := VerticalLayout {"));
        assert!(toast.contains("width: max(0px, root.width - 88px);"));
        assert!(toast.contains("padding-top: 2px;"));
        assert!(toast.contains("padding-bottom: 2px;"));
        assert!(toast.contains("message-text := Text {"));
        assert!(toast.contains("wrap: char-wrap;"));
        assert!(!toast.contains("overflow: elide;"));
        assert!(APP_WINDOW.contains(
            "out property <float> required-height: (toast.content-height + 20px) / 1px;"
        ));
        assert!(APP_WINDOW.contains("height: root.required-height * 1px;"));
        assert!(APP_WINDOW.contains("out property <float> layout-height: root.height / 1px;"));
        assert!(MAIN.contains("toast.get_required_height().max(TOAST_HEIGHT)"));
        assert!(MAIN.contains("show_toast_win(pos, toast_height)"));
    }

    #[test]
    fn multiline_toast_centers_icon_and_pauses_while_hovered() {
        let toast = COMPONENTS
            .split_once("export component Toast")
            .unwrap()
            .1
            .split_once("// 分段切换控件")
            .unwrap()
            .0;

        assert!(toast
            .contains("out property <bool> hovered: hover-area.has-hover || close-ta.has-hover;"));
        assert!(toast.contains("hover-area := TouchArea { }"));
        assert!(toast.contains(
            "// 图标随通知内容区域垂直居中；多行文本增高时仍保持视觉平衡。\n            VerticalLayout {\n                alignment: center;\n                horizontal-stretch: 0;"
        ));
        let close_button = toast.split_once("close-ta := TouchArea {").unwrap().1;
        assert!(!close_button.contains("height: 28px;"));
        assert!(!close_button.contains("vertical-stretch: 0;"));
        assert!(close_button.contains("vertical-alignment: center;"));
        assert!(APP_WINDOW.contains("width: 420px;"));
        assert!(!APP_WINDOW.contains("height: 76px;"));
        assert!(APP_WINDOW.contains("callback hover-state-changed(bool);"));
        assert!(
            MAIN.contains("wait_for_toast_timeout(&gen_reveal, myg, &hovered_reveal, duration)")
        );
    }

    #[test]
    fn monitor_disabled_route_exposes_auto_mode() {
        assert!(APP_WINDOW
            .contains("property <[string]> mode-options: [\n        root.t(\"mode.auto\"),"));
        assert!(APP_WINDOW.contains("disabled-index: root.monitor-auto-locked ? 1 : -1;"));
        let route_change = APP_WINDOW
            .split_once("changed resolution-route => {")
            .unwrap()
            .1
            .split_once("changed auto-mode")
            .unwrap()
            .0;
        assert!(!route_change.contains("root.mode = 1;"));
        assert!(!route_change.contains("root.auto-mode = false;"));
        assert!(!APP_WINDOW.contains("callback repair-monitor-auto-config();"));
        assert!(!APP_WINDOW.contains("monitor_auto.repair_selected"));
        assert!(APP_WINDOW.contains("callback set-monitor-auto-target(string);"));
        assert!(APP_WINDOW.contains("text: row.auto-target"));
        assert!(MAIN.contains("MonitorDisableAuto::start"));
        assert!(MONITOR_AUTO.contains("config::repair_monitor_auto_config_files"));
        assert!(MAIN.contains("monitor_auto_target_mode_id: ui.get_monitor_auto_target_mode_id()"));
    }

    #[test]
    fn monitor_auto_toggle_reaches_runtime_preflight_when_prerequisites_are_missing() {
        assert!(APP_WINDOW.contains(
            "enabled: root.auto-mode || (!root.driver-mode-busy && !root.auto-configuring);"
        ));
        assert!(!APP_WINDOW.contains("monitor-auto-can-enable"));
        assert!(!APP_WINDOW.contains("monitor-auto-elevated"));
        assert!(!MAIN.contains("set_monitor_auto_elevated"));
        assert!(MONITOR_AUTO.contains("if !monitor_device::process_is_elevated()?"));
        assert!(MONITOR_AUTO.contains("manual_display_state::load_saved_original()?.is_some()"));
    }

    #[test]
    fn monitor_auto_status_matches_the_cfg_route_install_detection() {
        assert!(!APP_WINDOW.contains("monitor-auto-region"));
        assert!(!MAIN.contains("set_monitor_auto_region"));
        assert!(!MAIN.contains("get_monitor_auto_region"));
        assert!(!APP_WINDOW.contains("monitor_auto.region_bound"));
        assert!(!APP_WINDOW.contains("monitor-auto-config-compliant-cn"));
        assert!(!APP_WINDOW.contains("monitor-auto-config-compliant-intl"));
        assert!(!APP_WINDOW.contains("monitor-auto-config-repairable-cn"));
        assert!(!APP_WINDOW.contains("monitor-auto-config-repairable-intl"));
        assert!(!MAIN.contains("refresh_monitor_auto_config_status"));
        // 自动路线从运行中进程的证据识别区服，设置里不再保存自动区服。
        // （settings.rs 的测试会写入该旧字段以验证它被忽略，因此只检查结构体定义。）
        assert!(!MAIN.contains("monitor_auto_region"));
        let settings_struct = SETTINGS
            .split_once("pub struct Settings {")
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        assert!(!settings_struct.contains("monitor_auto_region"));

        assert!(MAIN.contains("config_root_cn: PathBuf::from(&settings.config_root_cn),"));
        assert!(MAIN.contains("config_root_intl: PathBuf::from(&settings.config_root_intl),"));
        assert!(MONITOR_AUTO.contains("select_process_config(&cfg, &process)"));
        assert!(MONITOR_AUTO.contains("process.region"));
        assert!(MONITOR_AUTO.contains("optional_config_warning_with_targets"));
        assert!(MONITOR_AUTO.contains("区服识别结果"));
    }

    #[test]
    fn region_config_refresh_uses_one_state_update_helper() {
        assert!(MAIN.contains("fn update_region_ini_files("));
        assert!(MAIN.contains("update_region_ini_files(ui, region, &files);"));
        assert!(MAIN.contains("update_region_ini_files(&ui, region, &[]);"));
        assert!(!MAIN.contains("fn set_region_config_status("));
        assert!(!MAIN.contains("fn set_region_ini_files("));
        assert!(!MAIN.contains("fn clear_region_ini_files("));
    }

    #[test]
    fn auto_mode_success_notifications_are_optional_but_errors_are_visible() {
        let auto_mode = MAIN
            .split_once("fn set_auto_mode(")
            .unwrap()
            .1
            .split_once("fn request_close(")
            .unwrap()
            .0;
        assert!(MAIN.contains("fn set_status_for_toggle("));
        assert_eq!(auto_mode.matches("set_status_for_toggle(").count(), 2);
        assert!(
            auto_mode
                .matches("set_status(ui, &message, ToastKind::Error);")
                .count()
                >= 3
        );
        assert!(!auto_mode.contains("set_status_for_toggle(ui, &message, ToastKind::Error"));
        assert!(!auto_mode.contains("if notify {\n            set_status("));
        assert!(!auto_mode.contains("if notify {\n                            set_status("));
    }

    #[test]
    fn monitor_auto_runtime_statuses_retranslate_and_compact_actions_fit() {
        for (property, default_key) in [
            ("monitor-auto-phase-key", "monitor_auto.phase_disabled"),
            (
                "monitor-auto-guide-status-key",
                "monitor_auto.guide_missing",
            ),
        ] {
            assert!(APP_WINDOW.contains(&format!(
                "in property <string> {property}: \"{default_key}\";"
            )));
            assert!(APP_WINDOW.contains(&format!("root.t(root.{property})")));
        }

        assert!(!APP_WINDOW.contains("monitor-auto-config-status-cn-key"));
        assert!(!APP_WINDOW.contains("monitor-auto-config-status-intl-key"));
        assert!(!MAIN.contains("set_monitor_auto_config_status_cn_key"));
        assert!(!MAIN.contains("set_monitor_auto_config_status_intl_key"));
        assert!(MAIN.contains("ui.set_monitor_auto_guide_status_key(key.into());"));
        assert!(MAIN.contains("ui.set_monitor_auto_phase_key(key.into());"));
        assert!(!APP_WINDOW.contains("\"1280×882 · \""));

        assert!(!ZH_CN.contains("repair_selected ="));
        assert!(!EN.contains("repair_selected ="));
        assert!(ZH_CN.contains("guide_missing = \"开启时准备 1280×882 引导分辨率\""));
        assert!(ZH_CN.contains("guide_ready = \"1280×882 引导分辨率已准备\""));
        assert!(EN.contains("guide_missing = \"1280x882 guide mode prepared when enabled\""));
        assert!(EN.contains("guide_ready = \"1280x882 guide mode ready\""));
    }

    #[test]
    fn monitor_auto_repairs_config_during_enable_and_recheck() {
        assert!(!MAIN.contains("ui.on_repair_monitor_auto_config(move || {"));

        let prepare = MONITOR_AUTO
            .split_once("fn prepare_session(")
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        assert!(!prepare.contains("collect_bound_config_warnings"));
        assert!(!prepare.contains("ensure_region_config_ready"));

        let ensure_region = MONITOR_AUTO
            .split_once("fn ensure_region_config_ready(")
            .unwrap()
            .1
            .split_once("fn recheck_session(")
            .unwrap()
            .0;
        assert!(ensure_region.contains("config::inspect_monitor_auto_config("));
        assert!(ensure_region.contains("config::repair_monitor_auto_config_files("));

        let recheck = MONITOR_AUTO
            .split_once("fn recheck_session(")
            .unwrap()
            .1
            .split_once("fn ensure_same_display_source(")
            .unwrap()
            .0;
        assert!(!recheck.contains("ensure_config_ready(selected)?;"));
        assert!(MONITOR_AUTO.contains("MonitorDisableAutoEvent::ConfigWarning"));
        assert!(MONITOR_AUTO.contains("optional_config_warning_with_targets(&selected"));
    }

    #[test]
    fn monitor_auto_target_uses_stable_mode_id() {
        assert!(MAIN.contains("ui.on_set_monitor_auto_target(move |mode_id|"));
        assert!(MAIN.contains("ui.set_monitor_auto_target_mode_id(mode_id.into());"));
        assert!(MAIN
            .contains("row.auto_target = row.auto_target_eligible && row.id.as_str() == target;"));
        assert!(APP_WINDOW.contains("clicked => { root.set-monitor-auto-target(row.id); }"));
        assert!(APP_WINDOW.contains("text: row.auto-target"));
    }

    #[test]
    fn monitor_auto_exposes_target_without_region_selection() {
        assert!(!APP_WINDOW.contains("monitor-auto-region"));
        assert!(
            ZH_CN.contains("target_missing = \"自动目标：未设置，请在下方列表中点击“设为目标”\"")
        );
        assert!(ZH_CN.contains("target_status = \"自动目标：{0}\""));
        assert!(EN.contains("target_status = \"Auto target: {0}\""));
        assert!(APP_WINDOW.contains("in property <string> monitor-auto-target-label;"));
        assert!(APP_WINDOW.contains("root.t(\"monitor_auto.target_missing\")"));
        assert!(APP_WINDOW
            .contains("root.ta(\"monitor_auto.target_status\", [root.monitor-auto-target-label])"));
        assert!(MAIN.contains("ui.set_monitor_auto_target_label(target_label.into());"));
    }

    #[test]
    fn monitor_auto_missing_target_is_cleared_and_explained_actionably() {
        let apply_catalog = MAIN
            .split_once("fn apply_driver_catalog(ui: &AppWindow, catalog: &DriverModeCatalog) {")
            .unwrap()
            .1
            .split_once("fn refresh_driver_mode_target_rows")
            .unwrap()
            .0;
        assert!(apply_catalog.contains("if !target_valid && !target_mode_id.is_empty()"));
        assert!(apply_catalog.contains("ui.set_monitor_auto_target_mode_id(\"\".into());"));

        assert!(ZH_CN.contains(
            "monitor_auto_mode_requires_target = \"尚未设置自动目标。请先创建需要的拉伸分辨率，再在“可应用分辨率”列表中点击“设为目标”；1280×882 是引导分辨率。\""
        ));
        assert!(MONITOR_AUTO.contains("所选自动目标已不存在或不可用"));

        let enable = MAIN
            .split_once("fn set_auto_mode(")
            .unwrap()
            .1
            .split_once("fn request_close(")
            .unwrap()
            .0;
        assert!(enable.contains("set_status(ui, &message, ToastKind::Error);"));
    }

    #[test]
    fn monitor_auto_failed_pid_prompt_explains_retry_scope_and_recovery() {
        assert!(ZH_CN
            .contains("phase_failed_pid = \"本次游戏自动拉伸失败；请按错误提示处理后重启游戏\""));
        assert!(ZH_CN.contains(
            "monitor_auto_failed_for_pid = \"VALORANT PID {0} 自动拉伸失败: {1}。为避免重复切换，本次游戏运行期间不会再次尝试；请退出 VALORANT，处理问题后重新启动游戏。\""
        ));
    }

    #[test]
    fn monitor_auto_restores_an_active_manual_monitor_route_before_starting() {
        let enable = MAIN
            .split_once("fn set_auto_mode(")
            .unwrap()
            .1
            .split_once("fn request_close(")
            .unwrap()
            .0;

        assert!(MAIN.contains("monitor_disable_slot: &'a ManualMonitorSlot"));
        let take = enable
            .find("let manual_route = lock_manual_monitor_slot(monitor_disable_slot).take();")
            .unwrap();
        let restore = enable.find("active.restore()").unwrap();
        let auto_start = enable.find("MonitorDisableAuto::start").unwrap();
        assert!(take < restore && restore < auto_start);

        assert!(enable.contains("ui.set_monitor_route_active(false);"));
        assert!(enable.contains("runtime.monitor_auto_manual_route_restored"));
        assert!(enable.contains("*lock_manual_monitor_slot(monitor_disable_slot) = Some(active);"));
        assert!(enable.contains("ui.set_monitor_route_active(true);"));
        assert!(enable.contains("runtime.monitor_auto_manual_route_restore_failed"));
        assert!(ZH_CN.contains(
            "monitor_auto_manual_route_restore_failed = \"无法切换到自动拉伸：恢复手动禁用的 Monitor 失败。请先返回手动界面点击“启用 Monitor”，确认恢复成功后再重试：{0}\""
        ));
    }

    #[test]
    fn monitor_auto_locks_every_mode_and_path_mutation_surface() {
        assert!(APP_WINDOW.contains("can-refresh: !root.monitor-auto-locked;"));
        assert!(APP_WINDOW.contains(
            "enabled: !root.monitor-route-active\n                                        && !root.auto-mode\n                                        && !root.driver-mode-busy;"
        ));
        assert!(
            APP_WINDOW.contains("enabled: !root.auto-configuring && !root.monitor-auto-locked;")
        );
        assert!(APP_WINDOW
            .contains("enabled: !root.driver-mode-busy && !root.monitor-auto-locked && ("));
        assert!(APP_WINDOW.contains("&& !root.monitor-auto-locked\n                                                && !root.driver-mode-reorder-settling"));
        assert!(APP_WINDOW.contains("enabled: !row.active && !root.monitor-auto-locked;"));
        assert!(APP_WINDOW.contains("enabled: !row.auto-target && !root.monitor-auto-locked;"));
        assert!(MAIN.contains("if ui.get_driver_mode_busy() || ui.get_auto_mode() {"));
        assert!(MAIN.contains(
            "if ui.get_resolution_route() != 1 || ui.get_driver_mode_busy() || ui.get_auto_mode()"
        ));

        let region_switch = COMPONENTS
            .split_once("export component RegionSwitch inherits Rectangle {")
            .unwrap()
            .1
            .split_once("export component SquareButton")
            .unwrap()
            .0;
        assert!(region_switch.contains("in property <bool> enabled: true;"));
        assert!(region_switch.contains("enabled: root.enabled;"));
        assert!(region_switch.contains("mouse-cursor: root.enabled ? pointer : default;"));
    }

    #[test]
    fn monitor_auto_reports_runtime_phases_and_uses_prepared_catalog() {
        for key in [
            "monitor_auto.phase_waiting",
            "monitor_auto.phase_rechecking",
            "monitor_auto.phase_waiting_window",
            "monitor_auto.phase_disabling_monitors",
            "monitor_auto.phase_switching_guide",
            "monitor_auto.phase_waiting_guide_window",
            "monitor_auto.phase_waiting_guide_delay",
            "monitor_auto.phase_switching_target",
            "monitor_auto.phase_active",
            "monitor_auto.phase_restoring",
            "monitor_auto.phase_failed_pid",
            "monitor_auto.phase_disabled",
        ] {
            assert!(MAIN.contains(key), "missing runtime phase key: {key}");
        }
        assert!(MAIN.contains(
            "MonitorDisableAutoEvent::ModesPrepared(catalog) => apply_driver_catalog(ui, &catalog)"
        ));
        assert!(MONITOR_AUTO.contains("ensure_all_monitors_started_for_auto(&monitors)?;"));
        let start = MONITOR_AUTO
            .split_once("pub fn start<F>")
            .unwrap()
            .1
            .split_once("pub fn stop")
            .unwrap()
            .0;
        let prepare = start.find("prepare_session(&cfg)?").unwrap();
        let catalog = start.find("enumerate_primary_modes()?").unwrap();
        let spawn = start.find("thread::spawn").unwrap();
        assert!(prepare < catalog && catalog < spawn);
    }

    #[test]
    fn monitor_auto_enable_recovers_leftover_transaction_with_guidance() {
        let start = MONITOR_AUTO
            .split_once("pub fn start<F>")
            .unwrap()
            .1
            .split_once("pub fn stop")
            .unwrap()
            .0;
        // 开启时先就地恢复遗留自动拉伸，再进入常规预检。
        let recover = start.find("restore_pending_transaction()").unwrap();
        let prepare = start.find("prepare_session(&cfg)?").unwrap();
        assert!(recover < prepare);
        assert!(start.contains("需要先恢复显示器和原来的桌面分辨率"));
        assert!(start.contains("恢复记录已保留"));
        assert!(start.contains("pending_recovery_failure_message"));

        // 同一根因在预检、周期竞态、运行恢复与启动恢复出口保持一致引导。
        assert!(MONITOR_AUTO.contains("请关闭并重新开启自动模式以重试恢复"));
        assert!(
            ZH_CN.contains("monitor_auto_pending_restore_failed = \"上次自动拉伸未恢复完成：{0}")
        );
        assert!(ZH_CN.contains("重启 Windows 完成显示拓扑重建"));
        assert!(ZH_CN.contains("确认所有显示器在 Windows“设置 > 系统 > 显示”中可见"));
        assert!(ZH_CN.contains("恢复记录已保留，请勿删除"));
    }

    #[test]
    fn monitor_auto_waits_for_game_window_and_guide_adoption_before_target() {
        let apply = MONITOR_AUTO
            .split_once("fn apply_external_state")
            .unwrap()
            .1
            .split_once("fn set_phase")
            .unwrap()
            .0;

        let wait_window = apply.find("ops.wait_for_game_window_ready").unwrap();
        let disable = apply.find("ops.disable_monitor").unwrap();
        let guide = apply.find("ops.apply_mode(&journal.guide_mode)").unwrap();
        let wait_guide = apply.find(".wait_for_game_window_mode").unwrap();
        let guide_delay = apply.find("ops.wait_for_guide_delay").unwrap();
        let target = apply.find("ops.apply_mode(&journal.target_mode)").unwrap();
        assert!(wait_window < disable);
        assert!(guide < wait_guide && wait_guide < guide_delay && guide_delay < target);

        let wait_process_mode = MONITOR_AUTO
            .find("process::wait_for_process_window_mode")
            .unwrap();
        let flush_composition = MONITOR_AUTO
            .find("process::flush_desktop_composition")
            .unwrap();
        let recheck_display = MONITOR_AUTO
            .find("let actual = display::get_display_mode")
            .unwrap();
        assert!(wait_process_mode < flush_composition && flush_composition < recheck_display);
    }

    #[test]
    fn monitor_auto_guide_delay_is_persisted_configurable_and_locked_while_active() {
        assert!(APP_WINDOW.contains("in-out property <int> monitor-auto-guide-delay-ms: 3000;"));
        let delay_control = APP_WINDOW
            .split_once("text: root.t(\"monitor_auto.guide_delay_label\");")
            .unwrap()
            .1
            .split_once("FieldLabel {")
            .unwrap()
            .0;
        assert!(delay_control.contains("value <=> root.monitor-auto-guide-delay-ms;"));
        assert!(delay_control.contains("minimum: 100;"));
        assert!(delay_control.contains("maximum: 30000;"));
        assert!(delay_control.contains("step: 100;"));
        assert!(
            delay_control.contains("enabled: !root.monitor-auto-locked && !root.driver-mode-busy;")
        );
        assert!(APP_WINDOW
            .contains("changed monitor-auto-guide-delay-ms => { root.persist-settings(); }"));

        assert!(MAIN.contains(
            "ui.set_monitor_auto_guide_delay_ms(saved.monitor_auto_guide_delay_ms as i32);"
        ));
        assert!(MAIN
            .contains("monitor_auto_guide_delay_ms: ui.get_monitor_auto_guide_delay_ms() as u32,"));
        assert!(MAIN.contains("guide_delay: Duration::from_millis("));
    }

    #[test]
    fn monitor_auto_cfg_targets_use_matching_dropdown_controls() {
        let cfg_toggle_row = APP_WINDOW
            .split_once("monitor-auto-cfg-row := HorizontalLayout {")
            .unwrap()
            .1
            .split_once("                            HorizontalLayout {\n                                height: 64px;")
            .unwrap()
            .0;
        assert!(cfg_toggle_row.contains("horizontal-stretch: 0;"));
        assert!(cfg_toggle_row.contains("spacing: 6px;"));
        assert!(cfg_toggle_row.contains("popup-x: -monitor-auto-cfg-tips.x;"));
        assert!(cfg_toggle_row.contains("popup-width: monitor-auto-cfg-row.width;"));
        assert!(cfg_toggle_row.contains("popup-height: 72px;"));

        let cfg_targets = APP_WINDOW
            .split_once("text: root.t(\"monitor_auto.window_mode\");")
            .unwrap()
            .1
            .split_once("                    driver-mode-presets-title-row := HorizontalLayout {")
            .unwrap()
            .0;

        assert_eq!(cfg_targets.matches("ThemedSelect {").count(), 2);
        assert!(!cfg_targets.contains("CompactCheckBox {"));
        assert!(cfg_targets.contains(
            "options: root.monitor-auto-window-mode-options;\n                                        current <=> root.monitor-auto-window-mode-option;"
        ));
        assert!(!cfg_targets.contains("window-mode-tips := Tips {"));
        assert!(!cfg_targets.contains("monitor_auto.window_mode_tip"));
        assert!(cfg_targets.contains(
            "options: root.monitor-auto-fill-options;\n                                        current <=> root.monitor-auto-fill-option;"
        ));
        assert!(APP_WINDOW.contains(
            "property <int> monitor-auto-window-mode-option: root.monitor-auto-window-mode == 1 ? 0 : 1;"
        ));
        assert!(APP_WINDOW.contains(
            "root.t(\"monitor_auto.window_borderless\"),\n        root.t(\"monitor_auto.window_fullscreen\")"
        ));
        assert!(APP_WINDOW.contains(
            "changed monitor-auto-window-mode-option => {\n        root.monitor-auto-window-mode = root.monitor-auto-window-mode-option == 0 ? 1 : 0;\n    }"
        ));
        assert!(APP_WINDOW
            .contains("property <int> monitor-auto-fill-option: root.monitor-auto-fill ? 0 : 1;"));
        assert!(APP_WINDOW.contains(
            "changed monitor-auto-fill-option => {\n        root.monitor-auto-fill = root.monitor-auto-fill-option == 0;\n    }"
        ));
    }

    #[test]
    fn monitor_auto_layout_centers_switch_compacts_spacing_and_layers_delay_tips() {
        let status_card = APP_WINDOW
            .split_once("if root.mode == 0: Rectangle {")
            .unwrap()
            .1;
        let switch_wrapper = status_card
            .split_once("auto-toggle-wrap := VerticalLayout {")
            .unwrap()
            .1
            .split_once("ToggleSwitch {")
            .unwrap()
            .0;
        assert!(switch_wrapper.contains("alignment: center;"));

        assert!(APP_WINDOW.contains(
            "property <length> driver-manager-mode-offset: root.mode == 0 ? 190px : 0px;"
        ));
        assert!(APP_WINDOW.contains(
            "y: 96px;\n                        width: 100%;\n                        height: 32px;"
        ));
        assert!(APP_WINDOW.contains(
            "y: 132px + root.monitor-auto-multi-monitor-offset;\n                        width: 100%;\n                        height: 30px;"
        ));
        let delay_row = APP_WINDOW
            .split_once("monitor-auto-guide-delay-row := HorizontalLayout {")
            .unwrap()
            .1
            .split_once("FieldLabel {")
            .unwrap()
            .0;
        assert!(delay_row.contains("monitor-auto-guide-delay-tips := Tips {"));
        assert!(delay_row.contains("text: root.t(\"monitor_auto.guide_delay_tip\");"));
        assert!(delay_row.contains("popup-x: -monitor-auto-guide-delay-tips.x;"));
        assert!(delay_row.contains("popup-width: monitor-auto-guide-delay-row.width;"));
        assert!(ZH_CN.contains("guide_delay_label = \"引导分辨率延迟时间\""));

        let label = delay_row
            .find("text: root.t(\"monitor_auto.guide_delay_label\");")
            .unwrap();
        let tips = delay_row
            .find("monitor-auto-guide-delay-tips := Tips {")
            .unwrap();
        let spacer = delay_row
            .find("Rectangle { horizontal-stretch: 1; }")
            .unwrap();
        let spin_box = delay_row.find("CompactSpinBox {").unwrap();
        assert!(label < tips && tips < spacer && spacer < spin_box);
    }

    #[test]
    fn refresh_buttons_share_one_busy_spinner_and_auto_refresh_scope() {
        assert!(!APP_WINDOW.contains("if root.mode == 0: RegionStatusSwitch {"));

        assert_eq!(APP_WINDOW.matches("RefreshIconButton {").count(), 3);
        assert!(APP_WINDOW.contains("label: root.t(\"monitor_auto.refresh_devices\");"));
        assert!(APP_WINDOW.contains("busy: root.driver-mode-busy\n                                || (root.mode == 0 && root.auto-configuring);"));
        assert!(APP_WINDOW.contains("if root.mode == 0 {\n                                    root.refresh-monitor-auto-config();\n                                } else {\n                                    root.refresh-driver-modes();"));

        let performance_refresh_button = APP_WINDOW
            .split_once("if root.performance-page: VerticalLayout {")
            .unwrap()
            .1
            .split_once("\n                        }")
            .unwrap()
            .0;
        assert!(performance_refresh_button.contains("busy: root.performance-busy;"));
        assert!(performance_refresh_button.contains("root.refresh-performance();"));

        let guide_row = APP_WINDOW
            .split_once("text: root.t(root.monitor-auto-guide-status-key);")
            .unwrap()
            .1
            .split_once("if root.mode == 0: monitor-auto-guide-delay-row")
            .unwrap()
            .0;
        assert!(!guide_row.contains("E72C"));
        assert!(!guide_row.contains("refresh-monitor-auto-config"));

        assert!(COMPONENTS.contains("in property <bool> detecting: false;"));
        assert!(COMPONENTS.contains(
            "text: selected && root.selected-label != \"\" ? root.selected-label\n                    : root.detecting ? root.detecting-label"
        ));
        assert!(COMPONENTS.contains("in property <bool> spinning: false;"));
        assert!(COMPONENTS.contains("if !root.spinning: Text {"));
        assert!(COMPONENTS.contains("if root.spinning: spinning-indicator := Path {"));
        assert!(COMPONENTS
            .contains("private property <float> start: 1 * mod(animation-tick(), 800ms) / 800ms;"));
        assert!(!COMPONENTS.contains("transform-rotation: root.spinning"));
        assert!(COMPONENTS.contains("export component RefreshIconButton inherits IconButton {"));
        assert!(COMPONENTS.contains("in property <bool> busy: false;"));
        assert!(COMPONENTS.contains("enabled: root.can-refresh && !root.busy;"));
        assert!(COMPONENTS.contains("spinning: root.busy;"));

        let refresh_handler = MAIN
            .split_once("ui.on_refresh_monitor_auto_config(move || {")
            .unwrap()
            .1
            .split_once("ui.on_set_monitor_auto_target")
            .unwrap()
            .0;
        assert!(refresh_handler.contains("refresh_monitor_auto_page_async(&ui);"));

        let combined_refresh = MAIN
            .split_once("fn refresh_monitor_auto_page_async(ui: &AppWindow) {")
            .unwrap()
            .1
            .split_once("fn refresh_driver_modes_async")
            .unwrap()
            .0;
        assert!(combined_refresh.contains("ui.set_auto_configuring(true);"));
        assert!(combined_refresh.contains("ui.set_driver_mode_busy(true);"));
        assert!(combined_refresh.contains("load_driver_mode_snapshot()"));
        assert!(combined_refresh.contains("config::discover_cn_install_root()"));
        assert!(combined_refresh.contains("config::discover_intl_install_root()"));
        assert!(combined_refresh.contains("ui.set_auto_configuring(false);"));
        assert!(combined_refresh.contains("ui.set_driver_mode_busy(false);"));
    }

    #[test]
    fn monitor_panel_reads_and_controls_each_present_device_independently() {
        assert!(APP_WINDOW.contains("export struct MonitorPanelRow {"));
        assert!(APP_WINDOW.contains("in-out property <bool> monitor-panel-expanded: false;"));
        assert!(APP_WINDOW.contains(
            "monitor-panel-visible-list-height:\n        min(root.monitor-panel-rows.length, 4) * 32px;"
        ));
        assert!(APP_WINDOW.contains(
            "monitor-panel-height: root.monitor-panel-expanded\n        ? 34px + root.monitor-panel-error-height + root.monitor-panel-visible-list-height\n        : 28px;"
        ));
        assert!(APP_WINDOW.contains(
            "monitor-auto-driver-offset: root.mode == 0\n        ? root.monitor-panel-height + 8px\n        : 0px;"
        ));
        assert!(APP_WINDOW.contains("monitor_auto.hide_devices"));
        assert!(APP_WINDOW.contains("monitor_auto.show_devices"));
        assert!(APP_WINDOW.contains("for row[index] in root.monitor-panel-rows:"));
        assert!(APP_WINDOW.contains("text: row.instance-id;"));
        assert!(APP_WINDOW.contains("checked: row.started;"));
        assert!(APP_WINDOW.contains("root.set-monitor-enabled(row.instance-id, self.checked);"));
        assert!(APP_WINDOW.contains("callback refresh-monitor-panel();"));
        assert!(ZH_CN.contains("device_count = \"{0} 台 · 启动 {1} / 停止 {2}\""));
        assert!(MAIN.contains("Duration::from_millis(1200)"));
        assert!(MAIN.contains("apply_monitor_panel_result(&ui, result);"));
        assert!(MAIN.contains("monitor_device::enumerate_present_monitors()"));
        assert!(MAIN.contains("monitor_disable_auto::set_monitor_enabled_during_auto("));
        assert!(MAIN.contains("active.set_monitor_enabled(&instance_id, enabled)"));
        assert!(MONITOR_AUTO.contains("AUTO_TRANSACTION_LOCK: Mutex<()>"));
        assert!(
            MONITOR_ROUTE.contains("pub fn set_monitor_enabled(instance_id: &str, enabled: bool)")
        );
    }

    #[test]
    fn monitor_auto_target_button_reserves_space_for_chinese_and_english_labels() {
        let target_action = APP_WINDOW
            .split_once(
                "if root.mode == 0 && row.auto-target-eligible && !root.driver-mode-busy: VerticalLayout {",
            )
            .unwrap()
            .1
            .split_once("if !root.driver-mode-busy: VerticalLayout {")
            .unwrap()
            .0;

        assert!(target_action.contains("width: 100px;"));
        assert!(target_action.contains("root.t(\"monitor_auto.set_target\")"));
        assert!(target_action.contains("root.t(\"monitor_auto.target_selected\")"));
        assert!(ZH_CN.contains("set_target = \"设为目标\""));
        assert!(ZH_CN.contains("target_selected = \"自动目标\""));
        assert!(EN.contains("set_target = \"Set target\""));
        assert!(EN.contains("target_selected = \"Auto target\""));
    }

    #[test]
    fn monitor_auto_guide_resolution_cannot_be_selected_as_the_target() {
        assert!(APP_WINDOW.contains("auto-target-eligible: bool,"));
        assert!(
            MAIN.contains("auto_target_eligible: driver_modes::is_monitor_auto_target_eligible(")
        );

        let select_target = MAIN
            .split_once("ui.on_set_monitor_auto_target(move |mode_id| {")
            .unwrap()
            .1
            .split_once("// ---- NVIDIA / AMD custom mode 管理 ----")
            .unwrap()
            .0;
        assert!(select_target.contains("if !row.auto_target_eligible"));

        let prepare = MONITOR_AUTO
            .split_once("fn prepare_session(")
            .unwrap()
            .1
            .split_once("fn recheck_session")
            .unwrap()
            .0;
        let reject = prepare.find("is_monitor_auto_target_eligible").unwrap();
        let create_guide = prepare.find("ensure_monitor_auto_guide_mode()").unwrap();
        assert!(reject < create_guide);
        assert!(prepare.contains("1280x882 是引导分辨率，不能设为自动目标"));
    }

    #[test]
    fn driver_mode_presets_replace_1280x1024_with_1920x1440() {
        assert!(APP_WINDOW.contains("preset-1920-1440-selected"));
        assert!(APP_WINDOW.contains("text: \"1920×1440\";"));
        assert!(!APP_WINDOW.contains("preset-1280-1024-selected"));
        assert!(!APP_WINDOW.contains("text: \"1280×1024\";"));

        let create = MAIN
            .split_once("ui.on_create_driver_modes(")
            .unwrap()
            .1
            .split_once("ui.on_switch_driver_mode")
            .unwrap()
            .0;
        assert!(create.contains("preset_1920_1440"));
        assert!(create.contains("CustomModeRequest::new(1920, 1440)"));
        assert!(create.contains("ui.set_preset_1920_1440_selected(false);"));
        assert!(!create.contains("preset_1280_1024"));
        assert!(!create.contains("CustomModeRequest::new(1280, 1024)"));
    }

    #[test]
    fn driver_mode_presets_are_ordered_and_explain_the_recommended_targets() {
        let presets = APP_WINDOW
            .split_once("driver-mode-presets-title-row := HorizontalLayout {")
            .unwrap()
            .1
            .split_once("custom-mode-row := HorizontalLayout {")
            .unwrap()
            .0;

        assert!(presets.contains("text: root.t(\"home.presets\");"));
        assert!(presets.contains("driver-mode-presets-tips := Tips {"));
        assert!(presets.contains("text: root.t(\"home.presets_tip\");"));
        assert!(presets.contains("popup-x: -driver-mode-presets-tips.x;"));
        assert!(presets.contains("popup-width: driver-mode-presets-title-row.width;"));

        let label = presets.find("text: root.t(\"home.presets\");").unwrap();
        let tips = presets.find("driver-mode-presets-tips := Tips {").unwrap();
        let spacer = presets
            .find("Rectangle { horizontal-stretch: 1; }")
            .unwrap();
        assert!(label < tips && tips < spacer);

        let preset_1440 = presets.find("text: \"1440×1080\";").unwrap();
        let preset_1920 = presets.find("text: \"1920×1440\";").unwrap();
        let preset_1280 = presets.find("text: \"1280×960\";").unwrap();
        assert!(preset_1440 < preset_1920 && preset_1920 < preset_1280);

        assert!(ZH_CN.contains(
            "presets_tip = \"1080p建议目标分辨率：1440×1080\\n2K屏建议目标分辨率：1920×1440\""
        ));
        assert!(EN.contains(
            "presets_tip = \"1440x1080 or 1980x1440 is recommended as the stretch target resolution.\""
        ));
    }

    #[test]
    fn monitor_auto_reasserts_config_after_a_confirmed_game_exit() {
        let active_cycle = MONITOR_AUTO
            .split_once("if let Some(cycle) = active.as_mut() {")
            .unwrap()
            .1
            .split_once("let mut processes = watcher.valorant_processes();")
            .unwrap()
            .0;

        assert!(active_cycle.contains("confirmed_game_exit"));
        assert!(active_cycle.contains("if confirmed_game_exit {"));
        let restore = active_cycle.find("restore_transaction_if").unwrap();
        let repair = active_cycle
            .find("reassert_monitor_auto_config_after_exit")
            .unwrap();
        let waiting = active_cycle
            .rfind("MonitorDisableAutoPhase::WaitingForGame")
            .unwrap();
        assert!(restore < repair && repair < waiting);
        assert!(MONITOR_AUTO.contains("MonitorDisableAutoEvent::ConfigReasserted"));
    }

    #[test]
    fn active_display_observations_update_status_without_disabling_monitor_controls() {
        assert!(MAIN.contains("MonitorDisableAutoEvent::DisplayObserved"));
        assert!(MAIN.contains("\"monitor_auto.phase_active\" | \"monitor_auto.phase_changed\""));
        assert_eq!(
            APP_WINDOW
                .matches("root.monitor-auto-phase-key == \"monitor_auto.phase_changed\"")
                .count(),
            2
        );
        assert!(ZH_CN.contains("phase_changed ="));
    }

    #[test]
    fn valorant_config_directory_is_available_on_both_resolution_routes() {
        let config_section = APP_WINDOW
            .split_once("// ② VALORANT 安装或配置目录")
            .unwrap()
            .1
            .split_once("// 按主显示器实际显卡展示对应驱动选项")
            .unwrap()
            .0;

        assert!(config_section.contains("config-path-title-row := HorizontalLayout"));
        assert!(!config_section.contains("if root.resolution-route == 0: VerticalLayout"));
        assert!(!config_section.contains("if root.resolution-route == 0: Rectangle"));

        let startup_refresh = MAIN
            .split_once("// 启动时若已有保存的安装或配置目录")
            .unwrap()
            .1
            .split_once("// 自动监控句柄")
            .unwrap()
            .0;
        assert!(startup_refresh.contains("for region in [0, 1]"));
        assert!(!startup_refresh.contains("if saved.resolution_route == 0"));

        let route_change = MAIN
            .split_once("ui.on_resolution_route_changed(move |route| {")
            .unwrap()
            .1
            .split_once("// ---- 自动模式开关 ----")
            .unwrap()
            .0;
        assert!(route_change.contains(
            "            }\n            refresh_all_region_config_status(&ui);\n            save_settings(&ui);"
        ));
    }

    #[test]
    fn nvidia_scaling_controls_have_recommendation_tips() {
        assert!(APP_WINDOW.contains("scaling-method-tips := Tips {"));
        assert!(APP_WINDOW.contains("text: root.t(\"advanced.scaling_method_tip\");"));
        assert!(APP_WINDOW.contains("scaling-device-tips := Tips {"));
        assert!(APP_WINDOW.contains("text: root.t(\"advanced.scaling_device_tip\");"));
    }

    /// `nvcpl.dll` 不是 NVIDIA App 独有组件，因此加载必须探测控制面板等其他安装位置。
    #[test]
    fn nvcpl_is_probed_beyond_the_nvidia_app_directory() {
        for origin in [
            "NVIDIA App",
            "NVIDIA 控制面板",
            "NVIDIA 驱动注册表登记目录",
            "Windows 系统目录",
        ] {
            assert!(
                NVCPL.contains(&format!("\"{origin}\"")),
                "nvcpl.rs 必须探测{origin}"
            );
        }
        assert!(NVCPL.contains(r#"nvidia.join("Control Panel Client").join("nvcpl.dll")"#));
        assert!(NVCPL.contains(r"SOFTWARE\NVIDIA Corporation\Global\NvCplApi"));
        assert!(NVCPL.contains("LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32"));
    }

    /// 两个业务模块都必须复用同一个能力加载器，否则重构会退回到首个可加载 DLL
    /// 或硬编码 NVIDIA App 路径，无法覆盖控制面板-only 环境。
    #[test]
    fn nvcpl_consumers_share_one_loader_and_never_hardcode_a_path() {
        for (module, source) in [
            ("scaling.rs", &*SCALING),
            ("custom_resolution.rs", &*CUSTOM_RESOLUTION),
        ] {
            assert!(
                source.contains("use crate::nvcpl::NvCplLibrary;"),
                "{module} 必须通过 crate::nvcpl 加载 nvcpl.dll"
            );
            assert!(
                source.contains("NvCplLibrary::load_first_usable("),
                "{module} 必须声明所需导出并调用统一能力加载器"
            );
            assert!(
                !source.contains("LoadLibraryExW"),
                "{module} 不得自行加载 nvcpl.dll"
            );
            assert!(
                !source.contains(r#".join("NVIDIA App")"#),
                "{module} 不得硬编码 NVIDIA App 安装路径"
            );
        }
    }

    /// 只有"到处都缺失"才允许给安装引导；其他失败原因必须给修复引导。
    #[test]
    fn nvcpl_failure_guidance_is_conditional_on_the_actual_cause() {
        assert!(NVCPL.contains("if attempts.iter().all(is_missing_module) {"));
        assert!(NVCPL.contains("重新安装 NVIDIA 显卡驱动并保留控制面板组件"));
        assert!(NVCPL.contains("请更新或修复 NVIDIA 显卡驱动与控制面板组件"));
        assert!(NVCPL.contains("fn format_missing_symbol("));
        assert!(!MAIN.contains("请确认 NVIDIA App 已安装"));
    }

    #[test]
    fn amd_scaling_controls_have_driver_specific_tips() {
        for (id, key) in [
            ("amd-scaling-method-tips", "advanced.amd_scaling_method_tip"),
            ("amd-gpu-scaling-tips", "advanced.amd_gpu_scaling_tip"),
            (
                "amd-integer-scaling-tips",
                "advanced.amd_integer_scaling_tip",
            ),
            ("amd-hdcp-tips", "advanced.amd_hdcp_tip"),
        ] {
            assert!(APP_WINDOW.contains(&format!("{id} := Tips {{")));
            assert!(APP_WINDOW.contains(&format!("text: root.t(\"{key}\");")));
        }
        assert!(APP_WINDOW.contains("popup-width: amd-scaling-method-row.width;"));
        assert!(APP_WINDOW.contains("popup-width: amd-hdcp-row.width;"));
        assert!(APP_WINDOW
            .contains("enabled: root.scaling-settings-available && root.amd-gpu-scaling;"));
    }

    #[test]
    fn amd_scaling_tips_stay_next_to_their_labels() {
        for (row_id, next_id, tips_id) in [
            (
                "amd-gpu-scaling-row",
                "amd-integer-scaling-row",
                "amd-gpu-scaling-tips",
            ),
            (
                "amd-integer-scaling-row",
                "amd-hdcp-row",
                "amd-integer-scaling-tips",
            ),
            (
                "amd-hdcp-row",
                "if !root.scaling-settings-available",
                "amd-hdcp-tips",
            ),
        ] {
            let row = APP_WINDOW
                .split_once(&format!("{row_id} := HorizontalLayout {{"))
                .unwrap()
                .1
                .split_once(next_id)
                .unwrap()
                .0;
            let tips = row.find(&format!("{tips_id} := Tips {{")).unwrap();
            let spacer = row.find("Rectangle { horizontal-stretch: 1; }").unwrap();
            let toggle = row.find("ToggleSwitch {").unwrap();

            assert!(tips < spacer, "{tips_id} must precede the flexible spacer");
            assert!(spacer < toggle, "{row_id} spacer must precede its switch");
        }
    }

    #[test]
    fn vendor_scaling_is_grouped_below_the_install_directory() {
        let advanced_layout = APP_WINDOW
            .split_once("// ② VALORANT 安装或配置目录")
            .unwrap()
            .1;
        let install_directory = advanced_layout.find("config-path-title-row").unwrap();
        let vendor_scaling = advanced_layout
            .find("// 按主显示器实际显卡展示对应驱动选项")
            .unwrap();
        let custom_resolution = advanced_layout.find("// ③ 自定义目标分辨率").unwrap();

        assert!(install_directory < vendor_scaling);
        assert!(vendor_scaling < custom_resolution);
        assert!(advanced_layout.contains("if root.scaling-vendor == 1: VerticalLayout"));
        assert!(advanced_layout.contains("if root.scaling-vendor == 2: VerticalLayout"));
    }

    #[test]
    fn multi_monitor_hint_announces_full_stop_and_shifts_the_auto_page() {
        assert!(
            APP_WINDOW.contains("in property <bool> monitor-auto-multi-monitor-detected: false;")
        );
        assert!(APP_WINDOW.contains(
            "text: root.ta(\"monitor_auto.multi_monitor_hint\", [root.monitor-auto-monitor-count-text]);"
        ));
        assert!(APP_WINDOW.contains(
            "if root.mode == 0 && root.monitor-auto-multi-monitor-detected: VerticalLayout {"
        ));
        // 多屏提示与展开的 Monitor 区都参与自动模式的预设和模式列表定位。
        assert_eq!(
            APP_WINDOW
                .matches(
                    "+ root.monitor-auto-multi-monitor-offset + root.monitor-auto-driver-offset;"
                )
                .count(),
            4
        );
        assert!(APP_WINDOW.contains(
            "height: parent.height - 216px - root.driver-manager-mode-offset - root.monitor-auto-multi-monitor-offset - root.monitor-panel-list-offset;"
        ));
        assert!(MAIN.contains("monitor_count.is_some_and(|count| count >= 2)"));
        assert!(ZH_CN
            .contains("multi_monitor_hint = \"检测到 {0} 台显示器：自动拉伸期间将全部暂时停用"));
        assert!(EN.contains("multi_monitor_hint = \"Detected {0} monitors"));
    }

    #[test]
    fn translations_recompute_after_the_callback_handler_is_installed() {
        assert!(APP_WINDOW.contains("in-out property <bool> translations-ready: false;"));
        assert!(APP_WINDOW.contains(
            "return root.translations-ready ? root.translate(root.language, key, []) : \"\";"
        ));
        assert!(APP_WINDOW.contains(
            "return root.translations-ready ? root.translate(root.language, key, args) : \"\";"
        ));

        let handler = MAIN
            .find("ui.on_translate(|language, key, args| {")
            .unwrap();
        let ready = MAIN.find("ui.set_translations_ready(true);").unwrap();
        assert!(ready > handler);
    }

    #[test]
    fn language_selector_exposes_every_supported_language() {
        let options = APP_WINDOW
            .split_once("property <[string]> language-options: [")
            .unwrap()
            .1
            .split_once("];")
            .unwrap()
            .0;
        let expected = ["zh_cn", "en", "zh_tw", "zh_hk", "ja", "ko", "ru"];

        for (index, key) in expected.into_iter().enumerate() {
            let needle = format!("root.t(\"settings.languages.{key}\")");
            assert_eq!(options.matches(&needle).count(), 1);
            if index > 0 {
                let previous = format!("root.t(\"settings.languages.{}\")", expected[index - 1]);
                assert!(options.find(&previous).unwrap() < options.find(&needle).unwrap());
            }
        }

        let language_row = APP_WINDOW
            .split_once("// 语言")
            .unwrap()
            .1
            .split_once("// 分隔线")
            .unwrap()
            .0;
        assert!(language_row.contains("width: 160px;"));
    }

    #[test]
    fn monitor_frequency_reset_button_has_room_and_reset_semantics() {
        let reset_button = APP_WINDOW
            .split_once("monitor-frequency-reset-button := ActionButton {")
            .unwrap()
            .1
            .split_once("clicked =>")
            .unwrap()
            .0;

        assert!(reset_button.contains("width: 84px;"));
        assert!(reset_button.contains("btn-height: 30px;"));
        assert!(reset_button.contains("text: root.t(\"advanced.reset\");"));
        assert!(reset_button.contains("icon: \"\\u{E777}\";"));
        assert!(!reset_button.contains("width: 72px;"));
        assert!(!reset_button.contains("icon: \"\\u{E72C}\";"));
    }

    #[test]
    fn restore_original_english_label_fits_the_two_column_action_row() {
        assert!(APP_WINDOW.contains("text: root.t(\"home.restore_original_resolution\");"));
        assert!(EN.contains("restore_original_resolution = \"Restore original\""));
    }

    #[test]
    fn tips_use_one_window_level_overlay_above_every_sibling() {
        assert!(COMPONENTS.contains("export global TipsOverlayState {"));

        let tips_trigger = COMPONENTS
            .split_once("export component Tips inherits Rectangle")
            .unwrap()
            .1
            .split_once("export component TipsOverlay")
            .unwrap()
            .0;

        assert!(tips_trigger.contains("in property <length> anchor-height: 20px;"));
        assert!(tips_trigger.contains("height: root.anchor-height;"));
        assert!(tips_trigger.contains("indicator := Rectangle {"));
        assert!(tips_trigger.contains("y: (root.height - self.height) / 2;"));
        assert!(tips_trigger.contains("root.absolute-position.x + root.popup-x"));
        assert!(tips_trigger.contains("root.absolute-position.y + root.height + 6px"));
        // Tracking absolute-position recursively asks Slint to resolve the same item geometry while
        // AppWindow is being initialized and panics with "Recursion detected".
        assert!(!tips_trigger.contains("changed absolute-position =>"));
        assert!(!tips_trigger.contains("drop-shadow-blur"));

        let overlay_component = COMPONENTS
            .split_once("export component TipsOverlay")
            .unwrap()
            .1
            .split_once("export component Dialog")
            .unwrap()
            .0;
        assert!(overlay_component.contains("z: 100000;"));
        assert!(overlay_component.contains("visible: TipsOverlayState.visible;"));
        assert!(overlay_component.contains("text: TipsOverlayState.title;"));
        assert!(overlay_component.contains("text: TipsOverlayState.text;"));
        // popup-height 只是下限：正文按实际宽度换行后高度不够时卡片必须增高，不能截断。
        assert!(overlay_component
            .contains("out property <length> required-height: body-text.preferred-height + 34px;"));
        assert!(overlay_component
            .contains("height: max(TipsOverlayState.popup-height, root.required-height);"));
        assert!(overlay_component.contains("width: max(0px, root.width - 44px);"));
        let body = overlay_component
            .split_once("body-text := Text {")
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0;
        assert!(body.contains("wrap: word-wrap;"));
        assert!(!body.contains("height:"));
        assert!(!body.contains("overflow: elide;"));

        assert_eq!(APP_WINDOW.matches("TipsOverlay {").count(), 1);
        let last_dialog = APP_WINDOW.rfind(": Dialog {").unwrap();
        let top_overlay = APP_WINDOW.rfind("TipsOverlay {").unwrap();
        assert!(top_overlay > last_dialog);
        assert!(APP_WINDOW.contains("scrolled => { TipsOverlayState.visible = false; }"));

        for (name, anchor_height) in [
            ("scaling-method-tips", "30px"),
            ("scaling-device-tips", "30px"),
            ("scaling-override-tips", "24px"),
            ("ui-animations-tips", "24px"),
        ] {
            let instance = APP_WINDOW
                .split_once(&format!("{name} := Tips {{"))
                .unwrap()
                .1
                .split_once("popup-x:")
                .unwrap()
                .0;
            assert!(
                instance.contains(&format!("anchor-height: {anchor_height};")),
                "{name} does not match its control row height"
            );
        }
    }

    #[test]
    fn driver_manager_creates_custom_mode_without_pending_staging() {
        for removed in [
            "queue-custom-mode",
            "remove-pending-mode",
            "pending-mode-labels",
            "home.add_mode",
            "home.pending_modes",
        ] {
            assert!(!APP_WINDOW.contains(removed), "still contains {removed}");
        }
        for required in [
            "custom-mode-selected",
            "custom-mode-width",
            "custom-mode-height",
            "custom-mode-refresh",
            "home.custom_mode",
            "root.custom-mode-selected,",
            "root.custom-mode-width,",
            "root.custom-mode-height,",
            "root.custom-mode-refresh",
        ] {
            assert!(APP_WINDOW.contains(required), "missing {required}");
        }
    }

    #[test]
    fn performance_optimization_is_an_immediate_secondary_page() {
        assert!(APP_WINDOW.contains(
            r#"property <bool> secondary-page: root.advanced-page || root.performance-page;"#
        ));
        assert!(APP_WINDOW.contains(r#"property <bool> performance-page: false;"#));
        for selected_property in [
            r#"in-out property <bool> performance-game-mode-selected: false;"#,
            r#"in-out property <bool> performance-game-bar-selected: false;"#,
            r#"in-out property <bool> performance-capture-selected: false;"#,
            r#"in-out property <bool> performance-power-plan-selected: false;"#,
        ] {
            assert!(
                APP_WINDOW.contains(selected_property),
                "missing {selected_property}"
            );
        }
        for removed_property in [
            "performance-snapshot-available",
            "performance-game-mode-applied",
            "performance-game-bar-applied",
            "performance-capture-applied",
            "performance-power-plan-applied",
        ] {
            assert!(
                !APP_WINDOW.contains(removed_property),
                "stale performance transaction property: {removed_property}"
            );
        }
        assert!(APP_WINDOW.contains(r#"root.performance-page = true;"#));
        assert!(APP_WINDOW.contains(
            r#"root.advanced-page = false;
                                root.performance-page = false;"#
        ));
        assert_eq!(APP_WINDOW.matches("PerformanceOptionRow {").count(), 4);
        assert!(!APP_WINDOW.contains("performance.status_ready"));
        for removed_status_row_key in [
            "performance.status_restore_available",
            "performance.status_hint",
            "performance.busy",
        ] {
            assert!(
                !APP_WINDOW.contains(removed_status_row_key),
                "performance header still contains {removed_status_row_key}"
            );
        }
        assert!(APP_WINDOW.contains(
            r#"if root.performance-page: VerticalLayout {
                            alignment: center;
                            RefreshIconButton {"#
        ));
        for status_label in [
            r#"active-label: root.t("performance.game_mode_enabled");"#,
            r#"inactive-label: root.t("performance.game_mode_not_enabled");"#,
            r#"active-label: root.t("performance.game_bar_disabled");"#,
            r#"inactive-label: root.t("performance.game_bar_not_disabled");"#,
            r#"active-label: root.t("performance.capture_disabled");"#,
            r#"inactive-label: root.t("performance.capture_not_disabled");"#,
            r#"active-label: root.t("performance.power_plan_enabled");"#,
            r#"inactive-label: root.t("performance.power_plan_not_enabled");"#,
        ] {
            assert!(APP_WINDOW.contains(status_label), "missing {status_label}");
        }
        for applied_binding in [
            "applied: root.performance-game-mode-applied;",
            "applied: root.performance-game-bar-applied;",
            "applied: root.performance-capture-applied;",
            "applied: root.performance-power-plan-applied;",
        ] {
            assert!(
                !APP_WINDOW.contains(applied_binding),
                "stale applied binding: {applied_binding}"
            );
        }
        assert_eq!(
            APP_WINDOW
                .matches("enabled: !root.performance-busy;")
                .count(),
            4
        );
        assert!(!APP_WINDOW.contains("callback restore-performance();"));
        assert!(!APP_WINDOW.contains(r#"text: root.t("performance.restore");"#));
        assert!(!APP_WINDOW.contains("root.restore-performance();"));
        assert!(APP_WINDOW.contains("callback set-performance-option(int, bool);"));
        assert!(!APP_WINDOW.contains("callback apply-performance"));
        assert!(!APP_WINDOW.contains(r#"text: root.t("performance.apply");"#));
        for toggle_mapping in [
            "toggled(value) => { root.set-performance-option(0, value); }",
            "toggled(value) => { root.set-performance-option(1, value); }",
            "toggled(value) => { root.set-performance-option(2, value); }",
            "toggled(value) => { root.set-performance-option(3, value); }",
        ] {
            assert!(
                APP_WINDOW.contains(toggle_mapping),
                "missing {toggle_mapping}"
            );
        }
        assert!(APP_WINDOW.contains(r#"if root.performance-error != "": ScrollView"#));

        let option_row = APP_WINDOW
            .split_once("component PerformanceOptionRow inherits Rectangle")
            .unwrap()
            .1
            .split_once("component DragHandleDot inherits Rectangle")
            .unwrap()
            .0;
        assert!(option_row.contains("background: transparent;"));
        assert!(option_row.contains("in property <string> icon;"));
        assert!(!option_row.contains(r#"in property <bool> applied: false;"#));
        assert!(option_row.contains(r#"in-out property <bool> selected: false;"#));
        assert!(option_row.contains("callback toggled(bool);"));
        assert!(option_row.contains("toggled => { root.toggled(self.checked); }"));
        assert!(option_row.contains(r#"property <bool> emphasized-active: root.active;"#));
        assert!(!option_row.contains("root.applied && root.active"));
        assert!(option_row.contains("text: root.icon;"));
        assert!(!option_row.contains(r#"root.active ? "\u{E73E}" : "\u{E946}""#));
        assert!(
            option_row.contains(r#"text: root.active ? root.active-label : root.inactive-label;"#)
        );
        assert_eq!(
            option_row
                .matches("root.emphasized-active ? Theme.success-bg : Theme.control-inset")
                .count(),
            2
        );
        assert_eq!(
            option_row
                .matches("root.emphasized-active ? Theme.success : Theme.text-muted")
                .count(),
            2
        );
        assert!(!option_row.contains("background: root.active ? Theme.success-bg"));
        for item_icon in [
            r#"icon: "\u{E945}";"#,
            r#"icon: "\u{E7FC}";"#,
            r#"icon: "\u{E714}";"#,
            r#"icon: "\u{E7E8}";"#,
        ] {
            assert!(APP_WINDOW.contains(item_icon), "missing {item_icon}");
        }
        assert!(!APP_WINDOW.contains("PerformanceOptionCard"));

        let refresh_handler = MAIN
            .split_once("ui.on_refresh_performance(move ||")
            .unwrap()
            .1;
        assert!(refresh_handler.contains("std::thread::spawn(move ||"));
        assert!(refresh_handler.contains("upgrade_in_event_loop"));
        let set_handler = MAIN
            .split_once("ui.on_set_performance_option(move |option_index, enabled| {")
            .unwrap()
            .1
            .split_once("// ---- 浏览文件夹 ----")
            .unwrap()
            .0;
        assert!(set_handler.contains("std::thread::spawn(move ||"));
        assert!(set_handler.contains("upgrade_in_event_loop"));
        assert!(set_handler.contains("PerformanceOption::DisableGameBarController"));
        assert!(set_handler.contains("performance::set_option(option, enabled)"));
        assert!(set_handler.contains("result.as_ref().err().map(|_| performance::query_status())"));
        assert!(!set_handler.contains("query_snapshot_available"));
        assert!(!set_handler.contains("performance_cleared"));
        assert!(set_handler.contains(r#""runtime.performance_applied""#));
        assert!(MAIN.contains("ui.set_performance_error(message.clone().into());"));
        let status_setter = MAIN
            .split_once("fn set_performance_status(ui: &AppWindow, status: PerformanceStatus) {")
            .unwrap()
            .1
            .split_once("fn merge_performance_failure_state")
            .unwrap()
            .0;
        for setter in [
            "ui.set_performance_game_bar_disabled_active(status.game_bar_controller_disabled);",
            "ui.set_performance_game_mode_selected(status.game_mode_enabled);",
            "ui.set_performance_game_bar_selected(status.game_bar_controller_disabled);",
            "ui.set_performance_capture_selected(status.capture_disabled);",
            "ui.set_performance_power_plan_selected(status.high_performance_power_plan);",
        ] {
            assert!(status_setter.contains(setter), "missing {setter}");
        }
        assert!(!status_setter.contains("managed_selection"));
        assert!(!MAIN.contains("PerformanceFailureState"));
        assert!(!MAIN.contains("query_performance_after_failure"));
    }

    #[test]
    fn performance_backend_has_no_snapshot_or_restore_api() {
        for removed_symbol in [
            ["Performance", "Snapshot"].concat(),
            ["Performance", "Selection"].concat(),
            ["query", "_snapshot_available"].concat(),
            ["snapshot", "_path"].concat(),
            ["restore", "_with_ops"].concat(),
            ["rollback", "_failed_apply"].concat(),
            ["restore", "_external_state"].concat(),
            ["verify", "_snapshot_restored"].concat(),
        ] {
            assert!(
                !PERFORMANCE.contains(&removed_symbol),
                "stale performance API: {removed_symbol}"
            );
        }
        assert!(!MAIN.contains("performance-optimization.json"));
        assert!(!APP_WINDOW.contains("performance-snapshot-available"));
        assert!(PERFORMANCE.contains("pub fn set_option("));
        assert!(PERFORMANCE.contains("const BALANCED_SCHEME_GUID"));
    }
}
