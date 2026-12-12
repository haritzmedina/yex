#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod fs_ops;
mod integrations;
mod native_clipboard;
mod preview;
mod search;
mod state;
mod thumbnails;
mod ui;
mod util;
mod watcher;

use app::HexplorerApp;

fn main() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("hexplorer")
            .with_app_id("hexplorer")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([1000.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "hexplorer",
        native_options,
        Box::new(|cc| Ok(Box::new(HexplorerApp::new(cc)))),
    )
}
