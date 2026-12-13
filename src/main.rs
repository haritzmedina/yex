#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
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
mod ui;
mod undo;
mod updater;
mod util;
mod watcher;

use std::path::PathBuf;

use app::HexplorerApp;

fn main() -> eframe::Result {
    let (initial_path, initial_select) = std::env::args_os()
        .nth(1)
        .and_then(|argument| launch_target_from_arg(&argument.to_string_lossy()))
        .map_or((None, None), |(directory, select)| {
            (Some(directory), select)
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
        Box::new(move |cc| {
            Ok(Box::new(HexplorerApp::new(
                cc,
                initial_path,
                initial_select,
            )))
        }),
    )
}

/// Interpreta una ruta, una URL `smb://` o el formato de Explorer `/select,<ruta>`.
fn launch_target_from_arg(argument: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    let raw = argument.trim();
    if raw.is_empty() {
        return None;
    }

    let mut select = false;
    let target = if let Some((prefix, rest)) = raw.split_once(',')
        && prefix.trim().eq_ignore_ascii_case("/select")
    {
        select = true;
        rest.trim().trim_matches('"')
    } else {
        raw.trim_matches('"')
    };
    if target.is_empty() {
        return None;
    }

    let normalized = network::normalize_path_input(target);
    if normalized.is_empty() {
        return None;
    }
    let target = PathBuf::from(&normalized);
    let is_unc = network::is_unc_path(&target);
    let target = if is_unc || target.is_absolute() {
        target
    } else {
        std::env::current_dir().ok()?.join(target)
    };

    if select || target.is_file() {
        let parent = target.parent()?;
        if parent.is_dir() {
            return Some((parent.to_path_buf(), Some(target)));
        }
        return None;
    }

    if is_unc || target.is_dir() {
        Some((target, None))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "hexplorer_args_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        std::fs::create_dir_all(&path).expect("carpeta temporal");
        path
    }

    #[test]
    fn explorer_arguments_open_parent_and_select_file() {
        let dir = temp_dir("select");
        let file = dir.join("notas.txt");
        std::fs::write(&file, b"x").expect("archivo");

        let direct = launch_target_from_arg(&file.to_string_lossy()).expect("archivo directo");
        assert_eq!(direct.0, dir);
        assert_eq!(direct.1.as_deref(), Some(file.as_path()));

        let select_arg = format!("/select,{}", file.display());
        let selected = launch_target_from_arg(&select_arg).expect("select de Explorer");
        assert_eq!(selected.0, dir);
        assert_eq!(selected.1.as_deref(), Some(file.as_path()));

        let folder = launch_target_from_arg(&dir.to_string_lossy()).expect("carpeta");
        assert_eq!(folder.0, dir);
        assert!(folder.1.is_none());

        std::fs::remove_dir_all(dir).ok();
    }
}
