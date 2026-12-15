//! Papelera de reciclaje. Todas las consultas y acciones se ejecutan en hilos
//! de trabajo; la interfaz solo recibe mensajes.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;

use eframe::egui;
use trash::TrashItem;
use trash::os_limited;

use crate::i18n::Lang;
use crate::util::same_path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrashSize {
    Bytes(u64),
    Entries(usize),
    Unknown,
}

#[derive(Clone, Debug)]
pub struct TrashEntry {
    pub item: TrashItem,
    pub id_key: PathBuf,
    pub name: String,
    pub name_lower: String,
    pub original_location: String,
    pub original_location_lower: String,
    pub original_path: PathBuf,
    pub is_dir: bool,
    pub size: TrashSize,
}

impl TrashEntry {
    pub fn from_item(item: TrashItem, size: TrashSize, is_dir: bool) -> Self {
        let id_key = PathBuf::from(&item.id);
        let name = item.name.to_string_lossy().into_owned();
        let name_lower = name.to_lowercase();
        let original_path = item.original_path();
        let original_parent = original_parent_dir(&item);
        let original_location = original_parent.display().to_string();
        let original_location_lower = original_location.to_lowercase();
        Self {
            item,
            id_key,
            name,
            name_lower,
            original_location,
            original_location_lower,
            original_path,
            is_dir,
            size,
        }
    }

    pub fn original_parent_dir(&self) -> PathBuf {
        original_parent_dir(&self.item)
    }
}

/// Normaliza la carpeta padre original eliminando separadores finales sobrantes
/// excepto en raíces de unidad como `C:\`.
pub fn normalize_original_parent(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return path.to_path_buf();
    }
    if matches!(trimmed.as_bytes(), [drive, b':'] if drive.is_ascii_alphabetic()) {
        return PathBuf::from(format!("{trimmed}\\"));
    }
    PathBuf::from(trimmed)
}

/// Devuelve únicamente la carpeta de origen de un elemento en la Papelera.
pub fn original_parent_dir(item: &TrashItem) -> PathBuf {
    if !item.original_parent.as_os_str().is_empty() {
        return normalize_original_parent(&item.original_parent);
    }
    let full = item.original_path();
    if let Some(parent) = full.parent()
        && !parent.as_os_str().is_empty()
    {
        return normalize_original_parent(parent);
    }
    normalize_original_parent(&full)
}

#[derive(Debug)]
pub enum TrashBinMessage {
    Loaded {
        tab_id: u64,
        request_id: u64,
        result: Result<Vec<TrashEntry>, String>,
    },
    ActionFinished {
        summary: String,
        result: Result<(), String>,
        restored_dirs: Vec<PathBuf>,
    },
}

pub fn spawn_list(ctx: egui::Context, tx: Sender<TrashBinMessage>, tab_id: u64, request_id: u64) {
    thread::spawn(move || {
        let result = list_entries();
        let _ = tx.send(TrashBinMessage::Loaded {
            tab_id,
            request_id,
            result,
        });
        ctx.request_repaint();
    });
}

pub fn spawn_restore(
    ctx: egui::Context,
    tx: Sender<TrashBinMessage>,
    items: Vec<TrashItem>,
    lang: Lang,
) {
    thread::spawn(move || {
        let count = items.len();
        let mut restored_dirs: Vec<PathBuf> = Vec::new();
        for item in &items {
            let parent = original_parent_dir(item);
            if !parent.as_os_str().is_empty()
                && !restored_dirs.iter().any(|existing| same_path(existing, &parent))
            {
                restored_dirs.push(parent);
            }
        }
        let result = os_limited::restore_all(items)
            .map_err(|err| format!("{err}"));
        let summary = lang.trash_restored_summary(count);
        let _ = tx.send(TrashBinMessage::ActionFinished {
            summary,
            result,
            restored_dirs,
        });
        ctx.request_repaint();
    });
}

pub fn spawn_purge(
    ctx: egui::Context,
    tx: Sender<TrashBinMessage>,
    items: Vec<TrashItem>,
    lang: Lang,
) {
    thread::spawn(move || {
        let count = items.len();
        let result = os_limited::purge_all(items.iter())
            .map_err(|err| format!("{err}"));
        let summary = lang.trash_purged_summary(count);
        let _ = tx.send(TrashBinMessage::ActionFinished {
            summary,
            result,
            restored_dirs: Vec::new(),
        });
        ctx.request_repaint();
    });
}

pub fn spawn_empty(ctx: egui::Context, tx: Sender<TrashBinMessage>, lang: Lang) {
    thread::spawn(move || {
        let result = empty_recycle_bin();
        let summary = match &result {
            Ok(count) => lang.trash_purged_summary(*count),
            Err(_) => String::new(),
        };
        let result = result.map(|_| ());
        let _ = tx.send(TrashBinMessage::ActionFinished {
            summary,
            result,
            restored_dirs: Vec::new(),
        });
        ctx.request_repaint();
    });
}

fn list_entries() -> Result<Vec<TrashEntry>, String> {
    let items = os_limited::list().map_err(|err| format!("No se pudo leer la papelera: {err}"))?;
    let mut entries: Vec<TrashEntry> = items
        .into_iter()
        .map(|item| {
            let (size, is_dir) = match os_limited::metadata(&item) {
                Ok(metadata) => match metadata.size {
                    trash::TrashItemSize::Bytes(bytes) => (
                        TrashSize::Bytes(bytes),
                        std::path::Path::new(&item.id).is_dir(),
                    ),
                    trash::TrashItemSize::Entries(count) => (TrashSize::Entries(count), true),
                },
                Err(_) => (TrashSize::Unknown, std::path::Path::new(&item.id).is_dir()),
            };
            TrashEntry::from_item(item, size, is_dir)
        })
        .collect();
    entries.sort_by(|left, right| {
        right
            .item
            .time_deleted
            .cmp(&left.item.time_deleted)
            .then_with(|| left.name_lower.cmp(&right.name_lower))
    });
    Ok(entries)
}

fn empty_recycle_bin() -> Result<usize, String> {
    let items = os_limited::list().map_err(|err| format!("No se pudo leer la papelera: {err}"))?;
    let count = items.len();
    if count > 0 {
        os_limited::purge_all(items.iter())
            .map_err(|err| format!("No se pudo vaciar la papelera: {err}"))?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn sample_item(name: &str, original_parent: &str) -> TrashItem {
        TrashItem {
            id: OsString::from(format!(r"C:\$Recycle.Bin\{name}")),
            name: OsString::from(name),
            original_parent: PathBuf::from(original_parent),
            time_deleted: 1_700_000_000,
        }
    }

    #[test]
    fn copy_original_location_returns_only_parent_folder() {
        let item = sample_item("index.server.js", r"E:\DevelopProjects\dca-kraken");
        let entry = TrashEntry::from_item(item, TrashSize::Bytes(42), false);
        assert_eq!(
            entry.original_parent_dir(),
            PathBuf::from(r"E:\DevelopProjects\dca-kraken")
        );
        assert_eq!(entry.original_location, r"E:\DevelopProjects\dca-kraken");
    }

    #[test]
    fn normalize_original_parent_strips_trailing_slash_except_drive_root() {
        assert_eq!(
            normalize_original_parent(Path::new(r"E:\DevelopProjects\dca-kraken\")),
            PathBuf::from(r"E:\DevelopProjects\dca-kraken")
        );
        assert_eq!(
            normalize_original_parent(Path::new(r"C:\")),
            PathBuf::from(r"C:\")
        );
        assert_eq!(
            normalize_original_parent(Path::new(r"D:\\")),
            PathBuf::from(r"D:\")
        );
    }
}
