use anyhow::{Context, Result};
use slint::fontique_012::fontique;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, ModelRc, PlatformError, VecModel};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use vs::i18n::{self, Language};

slint::include_modules!();

struct PreviewPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for PreviewPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn register_fonts() -> Result<&'static str> {
    let mut collection = slint::fontique_012::shared_collection();
    for data in [
        include_bytes!("../assets/fonts/PlusJakartaSans-VF.ttf").as_slice(),
        include_bytes!("../assets/fonts/JetBrainsMono-VF.ttf").as_slice(),
    ] {
        collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
    }
    collection.load_system_fonts();
    ["Segoe Fluent Icons", "Segoe MDL2 Assets"]
        .into_iter()
        .find(|font| collection.family_id(font).is_some())
        .context("Windows icon font not found; install Segoe Fluent Icons or Segoe MDL2 Assets and rerun the example")
}

const TARGET_ID: &str = "1440x1080";
const TARGET_LABEL: &str = "1440×1080 · 240Hz";

fn configure_preview(ui: &AppWindow, language: Language, manual: bool) {
    ui.set_mode(if manual { 1 } else { 0 });
    ui.invoke_sync_theme(!manual, true);
    ui.set_auto_mode(!manual);
    ui.set_original_mode_available(manual);

    let monitor = match language {
        Language::ZhCn => "示例显示器",
        _ => "Example Display",
    };
    let width = if manual { 1440 } else { 1920 };
    ui.set_driver_target_text(format!("NVIDIA · {monitor} · {width}x1080 @ 240 Hz").into());
    ui.set_monitor_panel_summary(
        i18n::tr(language, "monitor_auto.device_count", &["1", "1", "0"]).into(),
    );
    ui.set_driver_mode_rows(ModelRc::new(VecModel::from(vec![
        DriverModeRow {
            id: TARGET_ID.into(),
            label: TARGET_LABEL.into(),
            owned: true,
            active: manual,
            auto_target: !manual,
            auto_target_eligible: true,
            hotkey_bound: manual,
            hotkey_label: "Ctrl+F1".into(),
            ..Default::default()
        },
        DriverModeRow {
            id: "1280x960".into(),
            label: "1280×960 · 240Hz".into(),
            order_index: 1,
            owned: true,
            auto_target_eligible: true,
            ..Default::default()
        },
        DriverModeRow {
            id: "1920x1080".into(),
            label: "1920×1080 · 240Hz".into(),
            order_index: 2,
            registered_existing: true,
            active: !manual,
            auto_target_eligible: true,
            ..Default::default()
        },
    ])));
}

fn write_preview(ui: &AppWindow, output: &Path, height: f32) -> Result<()> {
    ui.window().set_size(LogicalSize::new(440.0, height));
    slint::platform::update_timers_and_animations();
    let snapshot = ui.window().take_snapshot()?;
    let file = BufWriter::new(File::create(output)?);
    let mut encoder = png::Encoder::new(file, snapshot.width(), snapshot.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(snapshot.as_bytes())?;
    writer.finish()?;
    Ok(())
}

fn main() -> Result<()> {
    let platform = PreviewPlatform(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer));
    slint::platform::set_platform(Box::new(platform))?;
    let icon_font = register_fonts()?;
    let ui = AppWindow::new()?;
    ui.on_translate(|language, key, args| {
        let args = args.iter().collect::<Vec<_>>();
        i18n::tr(Language::from_index(language), key.as_str(), &args).into()
    });
    ui.set_translations_ready(true);
    ui.set_icon_font(icon_font.into());
    ui.set_config_ready_cn(true);
    ui.set_config_ready_intl(true);
    ui.set_monitor_auto_guide_ready(true);
    ui.set_monitor_auto_guide_status_key("monitor_auto.guide_ready".into());
    ui.set_monitor_auto_target_valid(true);
    ui.set_monitor_auto_target_mode_id(TARGET_ID.into());
    ui.set_monitor_auto_target_label(TARGET_LABEL.into());
    ui.set_monitor_auto_phase_key("monitor_auto.phase_waiting".into());
    ui.show()?;
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });

    let output_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/images");
    fs::create_dir_all(&output_dir)?;
    for (index, language) in [(0, Language::ZhCn), (1, Language::En)] {
        ui.set_language(index);
        for (mode, manual, height) in [("auto", false, 800.0), ("manual", true, 620.0)] {
            configure_preview(&ui, language, manual);
            let output = output_dir.join(format!("readme-{mode}-{}.png", language.code()));
            write_preview(&ui, &output, height)
                .with_context(|| format!("Could not render {}", output.display()))?;
            println!("Rendered {}", output.display());
        }
    }
    Ok(())
}
