//! ValStretch —— VALORANT 真实拉伸分辨率工具核心逻辑库。
//!
//! 这里集中放置与界面无关的逻辑，便于单元测试与跨平台编译：
//! - [`config`]   GameUserSettings.ini 的查找/备份/还原/拉伸改写
//! - [`display`]  桌面分辨率读取与切换
//! - [`display_target`] Windows 显示路径、Monitor 设备与 NVIDIA 输出身份探针
//! - [`process`]  VALORANT 进程检测
//! - [`monitor`]  自动监控线程（启动应用、退出还原）
//! - [`runtime_log`] 终端日志与应用内运行日志的统一分发
//! - [`settings`] 应用设置持久化

pub mod config;
pub mod custom_resolution;
pub mod display;
pub mod display_target;
pub mod driver_mode_hotkeys;
pub mod driver_modes;
pub mod i18n;
pub mod manual_display_state;
pub mod monitor;
pub mod monitor_device;
pub mod monitor_disable_route;
pub mod process;
pub mod qres;
pub mod runtime_log;
pub mod scaling;
pub mod settings;

#[cfg(windows)]
pub(crate) mod amd_adl;

#[cfg(windows)]
pub(crate) mod nvapi;

#[cfg(test)]
mod ui_contract_tests {
    const APP_WINDOW: &str = include_str!("../ui/app-window.slint");
    const COMPONENTS: &str = include_str!("../ui/components.slint");
    const MAIN: &str = include_str!("main.rs");
    const THEME: &str = include_str!("../ui/theme.slint");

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
            "if !root.driver-mode-busy: VerticalLayout {\n                                        alignment: center;\n                                        ActionButton {\n                                            width: 64px;\n                                            btn-height: 26px;\n                                            text: root.t(\"home.apply_mode\");"
        ));
        assert!(APP_WINDOW.contains(
            "if !root.driver-mode-busy: VerticalLayout {\n                                        alignment: center;\n                                        IconButton {\n                                            icon: \"\\u{E74D}\";"
        ));
    }

    #[test]
    fn active_driver_mode_is_derived_from_resolution_and_refresh_rate() {
        assert!(APP_WINDOW.contains("active: bool,"));
        assert!(APP_WINDOW.contains("text: root.t(\"home.active_mode\");"));
        assert!(APP_WINDOW.contains(": (row.active ? Theme.success-bg : Theme.surface-raised);"));
        assert!(MAIN.contains("active: mode.is_active_on(&catalog.target),"));
        assert_eq!(APP_WINDOW.matches("enabled: !row.active;").count(), 2);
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
        assert!(APP_WINDOW.contains("self.mouse-y - self.pressed-y,"));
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

        assert!(mode_list.contains(
            "height: max(mode-list-scroll.visible-height, root.driver-mode-rows.length * root.driver-mode-row-step + 24px);"
        ));
        assert!(mode_list.contains(
            "y: 20px + row.order-index * root.driver-mode-row-step\n                                    + self.reorder-offset-y;"
        ));
        assert!(mode_list.contains(
            "y: 18px + root.driver-mode-drag-source * root.driver-mode-row-step\n                                    + root.driver-mode-drag-offset-y;"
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
        assert!(APP_WINDOW.contains("+ mode-list-scroll.viewport-y < self.height + 3px;"));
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
        assert!(rows.contains("changed has-hover => {"));
        assert!(rows.contains("root.driver-mode-tooltip-text = row.registered-existing"));
        assert!(!rows.contains(
            "Text {\n                                        text: row.registered-existing"
        ));
        assert!(APP_WINDOW.contains("text: root.driver-mode-drag-hotkey-label;"));
    }

    #[test]
    fn driver_manager_uses_a_taller_window() {
        assert!(APP_WINDOW.contains("root.driver-manager-visible ? 620px"));
        assert!(APP_WINDOW.contains("changed driver-manager-visible =>"));
        assert!(
            MAIN.contains("let initial_height = if saved.resolution_route == 1 {\n        620.0")
        );
    }

    #[test]
    fn main_window_is_400px_wide_and_driver_labels_are_compact() {
        assert!(APP_WINDOW.contains("preferred-width: 400px;"));
        assert!(APP_WINDOW.contains("min-width: 400px;"));
        assert!(APP_WINDOW.contains("max-width: 400px;"));
        assert!(MAIN.contains("const MAIN_WINDOW_WIDTH: f32 = 400.0;"));
        assert!(MAIN.contains("format!(\"{}×{} · {:.0}Hz\""));
        assert!(!MAIN.contains("format!(\"{}x{} · {}\""));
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
    fn driver_mode_create_and_restore_actions_share_one_row() {
        let actions = APP_WINDOW
            .split_once("mode-actions-row := HorizontalLayout")
            .unwrap()
            .1
            .split_once("mode-list-scroll := ScrollView")
            .unwrap()
            .0;

        assert!(actions.contains("y: 174px;"));
        assert!(actions.contains("create-modes-button := ActionButton"));
        assert!(actions.contains("restore-mode-button := ActionButton"));
        assert_eq!(actions.matches("horizontal-stretch: 1;").count(), 2);
        assert!(APP_WINDOW.contains("mode-list-scroll := ScrollView {\n                        x: 0px;\n                        y: 216px;"));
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
        assert!(custom_row.contains(
            "checked <=> root.custom-mode-selected;\n                            horizontal-stretch: 1;"
        ));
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
            "out property <length> content-height: max(56px, content-layout.preferred-height + 4px);"
        ));
        assert!(toast.contains("content-layout := HorizontalLayout {"));
        assert!(toast.contains("message-layout := VerticalLayout {"));
        assert!(toast.contains("padding-top: 2px;"));
        assert!(toast.contains("padding-bottom: 2px;"));
        assert!(toast.contains("wrap: char-wrap;"));
        assert!(!toast.contains("overflow: elide;"));
        assert!(APP_WINDOW.contains(
            "out property <float> required-height: (toast.content-height + 20px) / 1px;"
        ));
        assert!(MAIN.contains("toast.get_required_height().max(TOAST_HEIGHT)"));
        assert!(
            MAIN.contains("show_toast_win(pos, screen_w as i32, screen_h as i32, toast_height)")
        );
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
        assert!(APP_WINDOW.contains("height: 76px;"));
        assert!(APP_WINDOW.contains("callback hover-state-changed(bool);"));
        assert!(
            MAIN.contains("wait_for_toast_timeout(&gen_reveal, myg, &hovered_reveal, duration)")
        );
    }

    #[test]
    fn monitor_disabled_route_marks_auto_mode_as_coming_soon() {
        assert!(APP_WINDOW.contains(
            "root.resolution-route == 1 ? root.t(\"mode.auto_coming_soon\") : root.t(\"mode.auto\")"
        ));
        assert!(APP_WINDOW.contains("disabled-index: root.resolution-route == 1 ? 0 : -1;"));
        let route_change = APP_WINDOW
            .split_once("changed resolution-route => {")
            .unwrap()
            .1
            .split_once("changed auto-mode")
            .unwrap()
            .0;
        assert!(route_change.contains("if (root.resolution-route == 1) {"));
        assert!(route_change.contains("root.mode = 1;"));
        assert!(route_change.contains("root.auto-mode = false;"));
    }

    #[test]
    fn nvidia_scaling_controls_have_recommendation_tips() {
        assert!(APP_WINDOW.contains("scaling-method-tips := Tips {"));
        assert!(APP_WINDOW.contains("text: root.t(\"advanced.scaling_method_tip\");"));
        assert!(APP_WINDOW.contains("scaling-device-tips := Tips {"));
        assert!(APP_WINDOW.contains("text: root.t(\"advanced.scaling_device_tip\");"));
    }

    #[test]
    fn nvidia_scaling_is_grouped_below_the_install_directory() {
        let advanced_layout = APP_WINDOW
            .split_once("// ② VALORANT 安装或配置目录")
            .unwrap()
            .1;
        let install_directory = advanced_layout.find("config-path-title-row").unwrap();
        let nvidia_scaling = advanced_layout.find("// NVIDIA App 缩放设置").unwrap();
        let custom_resolution = advanced_layout.find("// ③ 自定义目标分辨率").unwrap();

        assert!(install_directory < nvidia_scaling);
        assert!(nvidia_scaling < custom_resolution);
    }

    #[test]
    fn nvidia_scaling_tips_are_centered_and_layered_above_controls() {
        let tips = COMPONENTS
            .split_once("export component Tips")
            .unwrap()
            .1
            .split_once("export component Dialog")
            .unwrap()
            .0;

        assert!(tips.contains("in property <length> anchor-height: 20px;"));
        assert!(tips.contains("height: root.anchor-height;"));
        assert!(tips.contains("z: 1000;"));
        assert!(tips.contains("indicator := Rectangle {"));
        assert!(tips.contains("y: (root.height - self.height) / 2;"));
        assert!(tips.contains("y: root.height + 6px;"));

        for (name, anchor_height) in [
            ("scaling-method-tips", "30px"),
            ("scaling-device-tips", "30px"),
            ("scaling-override-tips", "24px"),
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
}
