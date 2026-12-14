//! Papelera de reciclaje. Todas las consultas y acciones se ejecutan en hilos
//! de trabajo; la interfaz solo recibe mensajes.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;

use eframe::egui;
use trash::TrashItem;
use trash::os_limited;

#[derive(Clone, Copy, Debug)]
pub enum TrashSize {
    Bytes(u64),
    Entries(usize),
    Unknown,
}

#[derive(Clone, Debug)]
pub struct TrashEntry {
    pub item: TrashItem,
    pub size: TrashSize,
}

impl TrashEntry {
    pub fn original_path(&self) -> PathBuf {
        self.item.original_path()
    }
}

#[derive(Debug)]
pub enum TrashBinMessage {
    Loaded {
        result: Result<Vec<TrashEntry>, String>,
    },
    ActionFinished {
        summary: String,
        result: Result<(), String>,
    },
}

pub fn spawn_list(ctx: egui::Context, tx: Sender<TrashBinMessage>) {
    thread::spawn(move || {
        let result = list_entries();
        let _ = tx.send(TrashBinMessage::Loaded { result });
        ctx.request_repaint();
    });
}

pub fn spawn_restore(ctx: egui::Context, tx: Sender<TrashBinMessage>, items: Vec<TrashItem>) {
    thread::spawn(move || {
        let count = items.len();
        let result = os_limited::restore_all(items)
            .map_err(|err| format!("No se pudieron restaurar los elementos: {err}"));
        let summary = if count == 1 {
            "1 elemento restaurado.".to_owned()
        } else {
            format!("{count} elementos restaurados.")
        };
        let _ = tx.send(TrashBinMessage::ActionFinished { summary, result });
        ctx.request_repaint();
    });
}

pub fn spawn_purge(ctx: egui::Context, tx: Sender<TrashBinMessage>, items: Vec<TrashItem>) {
    thread::spawn(move || {
        let count = items.len();
        let result = os_limited::purge_all(items.iter())
            .map_err(|err| format!("No se pudieron eliminar los elementos: {err}"));
        let summary = if count == 1 {
            "1 elemento eliminado permanentemente.".to_owned()
        } else {
            format!("{count} elementos eliminados permanentemente.")
        };
        let _ = tx.send(TrashBinMessage::ActionFinished { summary, result });
        ctx.request_repaint();
    });
}

pub fn spawn_empty(ctx: egui::Context, tx: Sender<TrashBinMessage>) {
    thread::spawn(move || {
        let result = empty_recycle_bin();
        let summary = match &result {
            Ok(count) if *count == 1 => "1 elemento eliminado permanentemente.".to_owned(),
            Ok(count) => format!("{count} elementos eliminados permanentemente."),
            Err(_) => "No se pudo vaciar la papelera.".to_owned(),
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
            let size = match os_limited::metadata(&item) {
                Ok(metadata) => match metadata.size {
                    trash::TrashItemSize::Bytes(bytes) => TrashSize::Bytes(bytes),
                    trash::TrashItemSize::Entries(count) => TrashSize::Entries(count),
                },
                Err(_) => TrashSize::Unknown,
            };
            TrashEntry { item, size }
        })
        .collect();
    entries.sort_by(|left, right| {
        right
            .item
            .time_deleted
            .cmp(&left.item.time_deleted)
            .then_with(|| left.item.name.cmp(&right.item.name))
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
