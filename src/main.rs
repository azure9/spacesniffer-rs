#![windows_subsystem = "windows"]

mod app;
mod disk_info;
mod fat_scanner;
mod mft_scanner;
mod scanner;
mod treemap;

use app::SpaceSnifferApp;

fn load_cjk_font(ctx: &egui::Context) {
    // Try common Windows CJK fonts in order of preference
    let candidates = [
        "C:/Windows/Fonts/msyh.ttc",   // Microsoft YaHei
        "C:/Windows/Fonts/simsun.ttc", // SimSun
        "C:/Windows/Fonts/simhei.ttf", // SimHei
    ];
    for path in &candidates {
        if let Ok(data) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("cjk".to_owned(), egui::FontData::from_owned(data).into());
            fonts.families.entry(egui::FontFamily::Proportional).or_default().push("cjk".to_owned());
            fonts.families.entry(egui::FontFamily::Monospace).or_default().push("cjk".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

fn main() -> eframe::Result<()> {
    // Load application icon
    let icon_bytes = include_bytes!("../res/logo.png");
    let icon_image = image::load_from_memory(icon_bytes)
        .expect("Failed to load icon")
        .to_rgba8();
    let (icon_width, icon_height) = icon_image.dimensions();
    let icon_data = icon_image.into_raw();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 800.0])
            .with_title("SpaceSniffer-rs")
            .with_icon(egui::IconData {
                rgba: icon_data,
                width: icon_width,
                height: icon_height,
            }),
        ..Default::default()
    };

    eframe::run_native(
        "SpaceSniffer-rs",
        options,
        Box::new(|cc| {
            load_cjk_font(&cc.egui_ctx);
            Ok(Box::new(SpaceSnifferApp::default()))
        }),
    )
}
