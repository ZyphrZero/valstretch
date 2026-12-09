//! `valstretch` 二进制单元测试：图标字体选择、日志格式、多显示器提示、模式文案、软件渲染器交互、快捷键输入与 Toast 布局。

mod ui_compatibility_tests {
    use super::super::window::select_icon_font;

    #[test]
    fn icon_font_prefers_fluent_and_falls_back_to_mdl2() {
        assert_eq!(select_icon_font(true, true), Some("Segoe Fluent Icons"));
        assert_eq!(select_icon_font(false, true), Some("Segoe MDL2 Assets"));
        assert_eq!(select_icon_font(false, false), None);
    }
}

mod runtime_log_ui_tests {
    use super::super::format_runtime_log_line;
    use log::Level;
    use vs::runtime_log::RuntimeLogEntry;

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

mod multi_monitor_hint_tests {
    use super::super::driver_panel::multi_monitor_hint_visible;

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

mod driver_mode_message_tests {
    use super::super::driver_panel::{create_driver_modes_message, delete_driver_mode_message};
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

        assert!(deleted.contains("旧记录"));
        assert!(deleted.contains("Windows 缩放缓存可能仍保留"));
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
        assert!(!deleted.contains("旧记录"));
        assert!(deleted.contains("Windows 缩放缓存可能仍保留"));
    }
}

mod icon_button_software_renderer_tests {
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel,
    };
    use slint::platform::{PlatformError, WindowAdapter};
    use slint::{ComponentHandle, PhysicalSize};
    use std::rc::Rc;
    use std::time::Duration;

    use super::super::window::apply_ui_animation_preference;
    use crate::AppWindow;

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
        import { IconButton } from "ui/components.slint";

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
        let ui = AppWindow::new().unwrap();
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

        apply_ui_animation_preference(true);
        let animated = value_shortly_after_switching_to(0.0);
        assert!(
            animated > 0.0 && animated < 1.0,
            "enabled interface animations must override Reduced motion, got {animated}"
        );

        std::thread::sleep(Duration::from_millis(450));
        slint::platform::update_timers_and_animations();
        assert_eq!(probe.get_value(), 0.0);

        apply_ui_animation_preference(false);
        assert_eq!(
            value_shortly_after_switching_to(1.0),
            1.0,
            "disabled interface animations must complete transitions instantly"
        );
    }
}

mod elevation_prompt_guard_tests {
    use super::super::startup::ElevationPromptGuard;

    #[test]
    fn guard_rejects_concurrent_prompts_and_releases_on_drop() {
        let first = ElevationPromptGuard::try_acquire()
            .expect("first elevation prompt acquisition should succeed");
        assert!(
            ElevationPromptGuard::try_acquire().is_none(),
            "second concurrent elevation prompt must be rejected while the first is in flight"
        );
        drop(first);
        assert!(
            ElevationPromptGuard::try_acquire().is_some(),
            "elevation prompt guard must release when dropped"
        );
    }
}

mod scaling_override_tests {
    use super::super::PendingBoolUpdate;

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

#[cfg(windows)]
mod driver_hotkey_input_tests {
    use super::super::hotkeys::{driver_hotkey_commit_error_message_key, hotkey_key_from_parts};
    use crate::tray_win;
    use vs::driver_mode_hotkeys::HotkeyKey;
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

#[cfg(windows)]
mod toast_tests {
    use super::super::toast::{
        toast_physical_metrics, toast_position, toast_timeout_remaining, TOAST_HEIGHT,
    };
    use crate::ToastWindow;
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
