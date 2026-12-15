//! Papelera de reciclaje. Todas las consultas y acciones se ejecutan en hilos
//! de trabajo; la interfaz solo recibe mensajes.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;

use eframe::egui;
use trash::TrashItem;
use trash::os_limited;

use crate::i18n::Lang;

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
        let original_location = if item.original_parent.as_os_str().is_empty() {
            original_path.display().to_string()
        } else {
            item.original_parent.display().to_string()
        };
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
        let result = os_limited::restore_all(items)
            .map_err(|err| format!("{err}"));
        let summary = lang.trash_restored_summary(count);
        let _ = tx.send(TrashBinMessage::ActionFinished { summary, result });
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
        let _ = tx.send(TrashBinMessage::ActionFinished { summary, result });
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
        let _ = tx.send(TrashBinMessage::ActionFinished { summary, result });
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
