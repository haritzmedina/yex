//! Estado del portapapeles interno de archivos.

use std::path::PathBuf;

use eframe::egui;

use crate::app::{HexplorerApp, TransferControl};
use crate::fs_ops::{self, TransferMode};
use crate::native_clipboard;
use crate::util::{count_elements, count_paths, paths_as_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipboardMode {
    Copy,
    Cut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipboardShortcut {
    Copy,
    Cut,
    Paste,
    ShiftDelete,
}

#[derive(Clone, Debug)]
pub(crate) struct FileClipboard {
    pub(crate) mode: ClipboardMode,
    pub(crate) paths: Vec<PathBuf>,
}

pub(crate) fn clipboard_shortcut_from_events(
    events: &[egui::Event],
    shift: bool,
) -> Option<ClipboardShortcut> {
    let mut shortcut = None;

    for event in events {
        match event {
            egui::Event::Copy => {
                shortcut = Some(ClipboardShortcut::Copy);
            }
            egui::Event::Cut => {
                shortcut = Some(if shift {
                    ClipboardShortcut::ShiftDelete
                } else {
                    ClipboardShortcut::Cut
                });
            }
            egui::Event::Paste(_) => {
                shortcut = Some(ClipboardShortcut::Paste);
            }
            _ => {}
        }
    }

    shortcut
}

impl HexplorerApp {
    pub(crate) fn has_file_clipboard(&self) -> bool {
        self.file_clipboard.is_some() || native_clipboard::is_file_list_available()
    }

    pub(crate) fn set_file_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if paths.is_empty() {
            return;
        }
        if self.active_operation.is_some() {
            self.set_error("Espera a que termine la operación en curso.");
            return;
        }

        self.file_clipboard = Some(FileClipboard {
            mode: if cut {
                ClipboardMode::Cut
            } else {
                ClipboardMode::Copy
            },
            paths: paths.clone(),
        });

        native_clipboard::spawn_set_file_list(
            self.ctx.clone(),
            self.fs_tx.clone(),
            paths.clone(),
            cut,
        );

        let text = if cut {
            format!(
                "{} en el portapapeles para mover. Pega con Ctrl+V.",
                count_elements(paths.len())
            )
        } else {
            format!(
                "{} en el portapapeles. Pega con Ctrl+V.",
                count_elements(paths.len())
            )
        };
        self.set_notice(text, false);
    }

    pub(crate) fn copy_selection(&mut self, cut: bool) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        self.set_file_clipboard(paths, cut);
    }

    pub(crate) fn paste_clipboard(&mut self) {
        let target_dir = self.active().current_dir.clone();
        self.paste_into(target_dir);
    }

    pub(crate) fn paste_into(&mut self, target_dir: PathBuf) {
        if let Some((paths, move_effect)) = native_clipboard::read_file_list() {
            self.drop_paths(paths, target_dir, !move_effect, move_effect);
            return;
        }

        let Some(clipboard) = self.file_clipboard.clone() else {
            self.set_error("El portapapeles de archivos está vacío.");
            return;
        };
        if clipboard.paths.is_empty() {
            self.file_clipboard = None;
            self.set_error("El portapapeles de archivos está vacío.");
            return;
        }

        let mode = match clipboard.mode {
            ClipboardMode::Copy => TransferMode::Copy,
            ClipboardMode::Cut => TransferMode::Move,
        };
        let moving = matches!(clipboard.mode, ClipboardMode::Cut);
        let Some(TransferControl {
            op_id,
            cancel,
            pause,
            finished,
            result,
        }) = self.begin_transfer_operation(&clipboard.paths, &target_dir, mode, moving)
        else {
            return;
        };

        fs_ops::spawn_copy_move(
            self.ctx.clone(),
            self.fs_tx.clone(),
            fs_ops::TransferRequest {
                op_id,
                sources: clipboard.paths,
                target_dir,
                mode,
                cancel,
                pause,
                finished,
                result,
            },
        );
    }

    pub(crate) fn copy_paths_text(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }

        let text = paths_as_text(&paths);
        fs_ops::spawn_copy_text(self.ctx.clone(), self.fs_tx.clone(), text);

        let message = if paths.len() == 1 {
            "Ruta copiada al portapapeles.".to_owned()
        } else {
            format!("{} copiadas al portapapeles.", count_paths(paths.len()))
        };
        self.set_notice(message, false);
    }
}
