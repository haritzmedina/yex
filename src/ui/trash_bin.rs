//! Modal de la Papelera de reciclaje.

use std::collections::HashSet;
use std::ffi::OsString;

use eframe::egui::{self, Align, Layout, RichText};
use trash::TrashItem;

use crate::app::YexApp;
use crate::trash_bin::{self, TrashBinMessage, TrashEntry, TrashSize};
use crate::util::format_size;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrashConfirmation {
    DeleteSelected,
    Empty,
}

pub(crate) struct TrashBinState {
    pub(crate) loading: bool,
    pub(crate) entries: Vec<TrashEntry>,
    pub(crate) selected: HashSet<OsString>,
    pub(crate) error: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) busy: bool,
    pub(crate) confirmation: Option<TrashConfirmation>,
}

impl Default for TrashBinState {
    fn default() -> Self {
        Self {
            loading: true,
            entries: Vec::new(),
            selected: HashSet::new(),
            error: None,
            notice: None,
            busy: false,
            confirmation: None,
        }
    }
}

impl YexApp {
    pub(crate) fn open_trash_bin(&mut self) {
        if self.trash_bin.is_some() {
            return;
        }
        self.trash_bin = Some(TrashBinState::default());
        trash_bin::spawn_list(self.ctx.clone(), self.trash_bin_tx.clone());
    }

    pub(crate) fn poll_trash_bin_messages(&mut self) {
        let mut reload = false;
        while let Ok(message) = self.trash_bin_rx.try_recv() {
            let Some(state) = &mut self.trash_bin else {
                continue;
            };
            match message {
                TrashBinMessage::Loaded { result } => {
                    state.loading = false;
                    state.busy = false;
                    match result {
                        Ok(entries) => {
                            state.error = None;
                            state.entries = entries;
                            state.selected.retain(|id| {
                                state.entries.iter().any(|entry| &entry.item.id == id)
                            });
                        }
                        Err(error) => {
                            state.entries.clear();
                            state.selected.clear();
                            state.error = Some(error);
                        }
                    }
                }
                TrashBinMessage::ActionFinished { summary, result } => {
                    state.busy = false;
                    match result {
                        Ok(()) => {
                            state.error = None;
                            state.notice = Some(summary);
                            state.selected.clear();
                            state.confirmation = None;
                            state.loading = true;
                            reload = true;
                        }
                        Err(error) => {
                            state.error = Some(error);
                        }
                    }
                }
            }
        }
        if reload {
            trash_bin::spawn_list(self.ctx.clone(), self.trash_bin_tx.clone());
        }
    }

    pub(crate) fn show_trash_bin(&mut self) {
        let Some(mut state) = self.trash_bin.take() else {
            return;
        };

        let mut close = false;
        let mut refresh = false;
        let mut restore_items: Vec<TrashItem> = Vec::new();
        let mut purge_items: Vec<TrashItem> = Vec::new();
        let mut empty_bin = false;

        let modal = egui::Modal::new(egui::Id::unique("yex_trash_bin")).show(&self.ctx, |ui| {
            ui.set_width(800.0);
            ui.set_min_height(460.0);
            ui.heading("Papelera de reciclaje");
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Los elementos se restauran a su ubicación original. Eliminar o vaciar es permanente.",
                )
                .weak(),
            );
            ui.add_space(8.0);

            let has_selection = !state.selected.is_empty();
            let can_act = has_selection && !state.busy && !state.loading;
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !state.busy && !state.loading,
                        egui::Button::new("Actualizar"),
                    )
                    .clicked()
                {
                    refresh = true;
                }
                if ui
                    .add_enabled(can_act, egui::Button::new("Restaurar"))
                    .clicked()
                {
                    restore_items = state
                        .entries
                        .iter()
                        .filter(|entry| state.selected.contains(&entry.item.id))
                        .map(|entry| entry.item.clone())
                        .collect();
                }
                if ui
                    .add_enabled(can_act, egui::Button::new("Eliminar permanentemente"))
                    .clicked()
                {
                    state.confirmation = Some(TrashConfirmation::DeleteSelected);
                }
                let empty_clicked = ui
                    .with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled(
                            !state.busy && !state.loading && !state.entries.is_empty(),
                            egui::Button::new("Vaciar papelera"),
                        )
                        .clicked()
                    })
                    .inner;
                if empty_clicked {
                    state.confirmation = Some(TrashConfirmation::Empty);
                }
            });

            if state.busy {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Procesando…").weak());
                });
            }

            if let Some(error) = &state.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            } else if let Some(notice) = &state.notice {
                ui.add_space(4.0);
                ui.label(RichText::new(notice).weak());
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            if state.loading {
                ui.add_space(18.0);
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Leyendo la Papelera de reciclaje…").weak());
                });
            } else if state.entries.is_empty() {
                ui.add_space(18.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("La Papelera de reciclaje está vacía.").weak());
                });
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("yex_trash_entries")
                    .max_height(350.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("yex_trash_grid")
                            .num_columns(5)
                            .striped(true)
                            .spacing([10.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("").strong());
                                ui.label(RichText::new("Nombre").strong());
                                ui.label(RichText::new("Ubicación original").strong());
                                ui.label(RichText::new("Eliminado").strong());
                                ui.label(RichText::new("Tamaño").strong());
                                ui.end_row();

                                for entry in &state.entries {
                                    let id = entry.item.id.clone();
                                    let mut checked = state.selected.contains(&id);
                                    if ui.checkbox(&mut checked, "").changed() {
                                        if checked {
                                            state.selected.insert(id.clone());
                                        } else {
                                            state.selected.remove(&id);
                                        }
                                    }
                                    let name = entry.item.name.to_string_lossy();
                                    ui.label(name.as_ref()).on_hover_text(name.as_ref());
                                    let original = entry.original_path();
                                    let original_text = original.display().to_string();
                                    ui.add(egui::Label::new(original_text.as_str()).truncate())
                                        .on_hover_text(original_text);
                                    ui.label(format_deleted(entry.item.time_deleted));
                                    ui.label(format_trash_size(entry.size));
                                    ui.end_row();
                                }
                            });
                    });
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Cerrar").clicked() {
                    close = true;
                }
            });
        });

        if state.confirmation.is_none() && modal.should_close() {
            close = true;
        }

        if let Some(confirmation) = state.confirmation {
            let (question, action, count) = match confirmation {
                TrashConfirmation::DeleteSelected => {
                    let count = state.selected.len();
                    (
                        format!(
                            "¿Eliminar permanentemente {}? Esta acción no se puede deshacer.",
                            count_label(count)
                        ),
                        "Eliminar permanentemente",
                        count,
                    )
                }
                TrashConfirmation::Empty => (
                    format!(
                        "¿Vaciar la Papelera de reciclaje? Se eliminarán permanentemente {}.",
                        count_label(state.entries.len())
                    ),
                    "Vaciar papelera",
                    state.entries.len(),
                ),
            };

            let confirm_modal =
                egui::Modal::new(egui::Id::unique("yex_trash_confirm")).show(&self.ctx, |ui| {
                    ui.set_width(460.0);
                    ui.heading("Confirmar eliminación");
                    ui.add_space(6.0);
                    ui.label(question);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(count > 0 && !state.busy, egui::Button::new(action))
                            .clicked()
                        {
                            match confirmation {
                                TrashConfirmation::DeleteSelected => {
                                    purge_items = state
                                        .entries
                                        .iter()
                                        .filter(|entry| state.selected.contains(&entry.item.id))
                                        .map(|entry| entry.item.clone())
                                        .collect();
                                    state.busy = true;
                                }
                                TrashConfirmation::Empty => {
                                    empty_bin = true;
                                    state.busy = true;
                                }
                            }
                            state.confirmation = None;
                        }
                        if ui.button("Cancelar").clicked() {
                            state.confirmation = None;
                        }
                    });
                });

            if confirm_modal.should_close() {
                state.confirmation = None;
            }
        }

        if refresh && !state.busy {
            state.loading = true;
            state.error = None;
            state.notice = None;
            trash_bin::spawn_list(self.ctx.clone(), self.trash_bin_tx.clone());
        }
        if !restore_items.is_empty() {
            state.busy = true;
            trash_bin::spawn_restore(self.ctx.clone(), self.trash_bin_tx.clone(), restore_items);
        }
        if !purge_items.is_empty() {
            state.busy = true;
            trash_bin::spawn_purge(self.ctx.clone(), self.trash_bin_tx.clone(), purge_items);
        }
        if empty_bin {
            state.busy = true;
            trash_bin::spawn_empty(self.ctx.clone(), self.trash_bin_tx.clone());
        }

        if !close {
            self.trash_bin = Some(state);
        }
    }
}

fn count_label(count: usize) -> String {
    if count == 1 {
        "1 elemento".to_owned()
    } else {
        format!("{count} elementos")
    }
}

fn format_trash_size(size: TrashSize) -> String {
    match size {
        TrashSize::Bytes(bytes) => format_size(bytes),
        TrashSize::Entries(1) => "1 elemento".to_owned(),
        TrashSize::Entries(entries) => format!("{entries} elementos"),
        TrashSize::Unknown => "—".to_owned(),
    }
}

fn format_deleted(seconds: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%d/%m/%Y %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}
