#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod fs_ops;
mod integrations;
mod native_clipboard;
mod preview;
mod search;
mod shell;
mod state;
mod thumbnails;
mod ui;
mod util;
mod watcher;

use std::path::PathBuf;

use app::HexplorerApp;

fn main() -> eframe::Result {
    let initial_path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .and_then(|path| {
            let path = if path.is_absolute() {
                path
            } else {
                std::env::current_dir().ok()?.join(path)
            };
            path.is_dir().then_some(path)
        });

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
        Box::new(move |cc| Ok(Box::new(HexplorerApp::new(cc, initial_path)))),
    )
}
