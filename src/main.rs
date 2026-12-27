#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod bulk_rename;
mod cli;
mod config;
mod file_icons;
mod fs_ops;
#[cfg(feature = "hidden-qa")]
mod hidden_qa;
mod i18n;
mod integrations;
mod native_clipboard;
mod native_dnd;
mod network;
mod palette;
mod preview;
mod recent;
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
mod win_frame;

use std::path::PathBuf;

use app::{StartupProfiler, YexApp};
use cli::Launch;
use ui::fonts;

fn main() -> eframe::Result {
    let startup_profiler = StartupProfiler::from_env();
    #[cfg(feature = "hidden-qa")]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().is_some_and(|arg| arg == "--qa-hidden") {
            let path = PathBuf::from(args.next().expect("QA sandbox path"));
            let initial = args.next().map(PathBuf::from).unwrap_or_else(|| path.join("files"));
            hidden_qa::start(&path);
            return run_gui(Some(initial), None, startup_profiler);
        }
    }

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
        } => run_gui(initial_path, initial_select, startup_profiler),
    }
}

fn run_gui(
    initial_path: Option<PathBuf>,
    initial_select: Option<PathBuf>,
    mut startup_profiler: StartupProfiler,
) -> eframe::Result {
    win_frame::enable_per_monitor_dpi_awareness();
    let system_fonts = fonts::load_system_fonts();
    startup_profiler.mark_fonts_loaded();
    let startup = app::Startup::load(&mut startup_profiler);
    startup_profiler.mark_startup_load();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("yex")
        .with_app_id("yex")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([
            win_frame::MIN_WINDOW_WIDTH_LOGICAL,
            win_frame::MIN_WINDOW_HEIGHT_LOGICAL,
        ]);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let native_options = eframe::NativeOptions {
        viewport,
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        "yex",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(YexApp::new(
                cc,
                initial_path,
                initial_select,
                system_fonts,
                startup,
                startup_profiler,
            )))
        }),
    )
}

fn window_icon() -> Option<eframe::egui::IconData> {
    let image = image::load_from_memory(include_bytes!("../assets/yex.ico"))
        .ok()?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Some(eframe::egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}
