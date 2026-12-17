//! Puente con el portapapeles de archivos de Windows (`CF_HDROP`).

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;

use clipboard_win::formats::{CF_HDROP, FileList, RawData};
use clipboard_win::{Clipboard, get_clipboard, register_format};
use eframe::egui;

use crate::fs_ops::FsMessage;

const PREFERRED_DROP_EFFECT: &str = "Preferred DropEffect";
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

/// Indica si el portapapeles nativo contiene una lista de archivos.
pub fn is_file_list_available() -> bool {
    clipboard_win::is_format_avail(CF_HDROP)
}

/// Vacía la lista en segundo plano si el usuario no ha cambiado el portapapeles.
pub fn spawn_clear_file_list() {
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
    // SAFETY: `GetClipboardSequenceNumber` solo consulta un contador global del sistema.
    let sequence = unsafe { GetClipboardSequenceNumber() };
    thread::spawn(move || {
        if let Ok(_clipboard) = Clipboard::new_attempts(10) {
            // SAFETY: `GetClipboardSequenceNumber` solo consulta un contador global del sistema.
            let current_sequence = unsafe { GetClipboardSequenceNumber() };
            if sequence == current_sequence && is_file_list_available() {
                let _ = clipboard_win::empty();
            }
        }
    });
}

pub fn spawn_read_file_list(ctx: egui::Context, tx: Sender<FsMessage>, target_dir: PathBuf) {
    thread::spawn(move || {
        let native = read_file_list();
        let _ = tx.send(FsMessage::ClipboardRead { target_dir, native });
        ctx.request_repaint();
    });
}

/// Lee una lista de archivos del portapapeles nativo. Devuelve las rutas y si
/// el origen solicitó moverlas (`DROPEFFECT_MOVE`).
fn read_file_list() -> Option<(Vec<PathBuf>, bool)> {
    if !is_file_list_available() {
        return None;
    }

    let paths: Vec<String> = get_clipboard(FileList).ok()?;
    let paths: Vec<PathBuf> = paths
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    if paths.is_empty() {
        return None;
    }

    let move_effect = register_format(PREFERRED_DROP_EFFECT)
        .and_then(|format| get_clipboard::<Vec<u8>, _>(RawData(format.get())).ok())
        .is_some_and(|bytes| drop_effect_is_move(&bytes));

    Some((paths, move_effect))
}

/// Copia o corta una lista de rutas hacia el Explorador de Windows.
pub fn spawn_set_file_list(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    paths: Vec<PathBuf>,
    move_effect: bool,
) {
    thread::spawn(move || {
        if let Err(err) = set_file_list(&paths, move_effect) {
            let _ = tx.send(FsMessage::Notice {
                text: format!(
                    "No se pudo escribir la lista de archivos en el portapapeles de Windows: {err}"
                ),
                is_error: true,
            });
            ctx.request_repaint();
        }
    });
}

pub(crate) fn set_file_list(paths: &[PathBuf], move_effect: bool) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }

    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let _clipboard = Clipboard::new_attempts(10)
        .map_err(|err| format!("no se pudo abrir el portapapeles: {err}"))?;
    clipboard_win::empty().map_err(|err| format!("no se pudo vaciar el portapapeles: {err}"))?;
    clipboard_win::raw::set_file_list(&paths)
        .map_err(|err| format!("no se pudo establecer CF_HDROP: {err}"))?;

    if let Some(format) = register_format(PREFERRED_DROP_EFFECT) {
        let effect = if move_effect {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        let _ = clipboard_win::raw::set_without_clear(format.get(), &effect.to_le_bytes());
    }

    Ok(())
}

/// Detecta Ctrl+V incluso cuando egui-winit consume el atajo porque el
/// portapapeles solo contiene `CF_HDROP` y ningún texto.
#[cfg(windows)]
pub fn ctrl_v_is_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_V};

    // SAFETY: `GetAsyncKeyState` acepta códigos de tecla virtual estándar sin precondiciones de memoria.
    unsafe {
        (GetAsyncKeyState(i32::from(VK_CONTROL)) as u16 & 0x8000) != 0
            && (GetAsyncKeyState(i32::from(VK_V)) as u16 & 0x8000) != 0
    }
}

#[cfg(not(windows))]
pub fn ctrl_v_is_down() -> bool {
    false
}

fn drop_effect_is_move(bytes: &[u8]) -> bool {
    bytes
        .get(..4)
        .and_then(|bytes| bytes.try_into().ok())
        .is_some_and(|bytes| u32::from_le_bytes(bytes) == DROPEFFECT_MOVE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_move_effect_from_little_endian_bytes() {
        assert!(drop_effect_is_move(&DROPEFFECT_MOVE.to_le_bytes()));
        assert!(!drop_effect_is_move(&DROPEFFECT_COPY.to_le_bytes()));
        assert!(!drop_effect_is_move(&[]));
    }
}
