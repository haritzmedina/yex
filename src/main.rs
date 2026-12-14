#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cli;
mod config;
mod file_icons;
mod fs_ops;
mod integrations;
mod native_clipboard;
mod network;
mod preview;
mod search;
mod shell;
mod state;
mod taskbar;
mod thumbnails;
mod trash_bin;
mod ui;
mod undo;
mod updater;
mod util;
mod watcher;

use std::path::PathBuf;

use app::YexApp;
use cli::Launch;

fn main() -> eframe::Result {
    let launch = match cli::parse(std::env::args_os().skip(1)) {
        Ok(launch) => launch,
        Err(error) => {
            cli::prepare_console();
            eprintln!("yex: {error}");
            std::process::exit(1);
        }
    };

    match launch {
        Launch::Headless(command) => {
            cli::prepare_console();
            match cli::run(command) {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("yex: {error}");
                    std::process::exit(1);
                }
            }
        }
        Launch::Gui {
            initial_path,
            initial_select,
        } => run_gui(initial_path, initial_select),
    }
}

fn run_gui(initial_path: Option<PathBuf>, initial_select: Option<PathBuf>) -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("yex")
            .with_app_id("yex")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([1000.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "yex",
        native_options,
        Box::new(move |cc| Ok(Box::new(YexApp::new(cc, initial_path, initial_select)))),
    )
}
