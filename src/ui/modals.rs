//! Diálogos y ventanas modales de la aplicación.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::Sender;

use eframe::egui::{self, Align, Color32, Key, Layout, Margin, RichText, Sense, Stroke, TextWrapMode, Vec2};
use trash::TrashItem;
use zeroize::Zeroize;

use crate::app::YexApp;
use crate::bulk_rename::{
    self, BulkNumberFormat, BulkRenameConflict, BulkRenameMode, BulkRenameOptions,
    BulkRenamePreviewRow, BulkRenameSource, BulkRenameStatus,
};
use crate::config::{ThemeMode, ViewMode};
use crate::fs_ops::{
    self, ConflictChoice, ConflictInfo, ConflictResponse, MultiKind, MultiPropertiesData,
    PropertiesData,
};
use crate::i18n::{Lang, LanguagePreference};
use crate::network;
use crate::palette::{self, PaletteAction, PaletteCategory, PaletteEntry};
use crate::ui::icons::{
    LinkIcon, SettingsIcon, paint_entry_icon, paint_link_icon, settings_close_button,
    settings_tab_button,
};
use crate::ui::theme::{
    apply_theme, border_color, card_frame, detect_system_dark, effective_dark, surface_base,
    surface_raised, text_edit_bg,
};
use crate::updater::{self, UpdateStatus};
use crate::util::{format_full_datetime, format_size, same_path};

const PALETTE_ROW_HEIGHT: f32 = 42.0;
const PALETTE_ROW_GAP: f32 = 2.0;
const PALETTE_MAX_VISIBLE_ROWS: usize = 8;
const PALETTE_FRAME_MARGIN: f32 = 10.0;
const PALETTE_FRAME_STROKE: f32 = 1.0;
const PALETTE_SEARCH_BOX_HEIGHT: f32 = 36.0;
const PALETTE_SEARCH_GAP: f32 = 6.0;
const PALETTE_EMPTY_LIST_HEIGHT: f32 = 64.0;

/// Altura determinista de la lista de resultados para `visible_count` filas
/// visibles (entre 1 y 8 filas, sin depender de memoria previa de egui).
pub(crate) fn palette_list_height(visible_count: usize) -> f32 {
    let rows = visible_count.clamp(1, PALETTE_MAX_VISIBLE_ROWS) as f32;
    rows * PALETTE_ROW_HEIGHT + (rows - 1.0) * PALETTE_ROW_GAP
}

/// Altura total de la tarjeta de la paleta calculada en cada frame.
pub(crate) fn palette_total_height(visible_count: usize, empty: bool) -> f32 {
    let list_height = if empty {
        PALETTE_EMPTY_LIST_HEIGHT
    } else {
        palette_list_height(visible_count)
    };
    2.0 * (PALETTE_FRAME_MARGIN + PALETTE_FRAME_STROKE)
        + PALETTE_SEARCH_BOX_HEIGHT
        + PALETTE_SEARCH_GAP
        + list_height
}

pub(crate) struct PropertiesState {
    pub(crate) request_id: u64,
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) loading: bool,
    pub(crate) data: Option<PropertiesData>,
    pub(crate) multi: Option<MultiPropertiesData>,
    pub(crate) error: Option<String>,
    pub(crate) cancel: Arc<AtomicBool>,
}

pub(crate) struct DefenderResultState {
    pub(crate) path: PathBuf,
    pub(crate) result: Result<String, String>,
}

pub(crate) struct SmbLoginState {
    pub(crate) tab_id: u64,
    pub(crate) target: PathBuf,
    pub(crate) server: String,
    pub(crate) remote: String,
    pub(crate) user: String,
    pub(crate) password: String,
    pub(crate) remember: bool,
    pub(crate) pending: bool,
    pub(crate) error: Option<String>,
    pub(crate) focus: bool,
}

impl Drop for SmbLoginState {
    fn drop(&mut self) {
        self.user.zeroize();
        self.password.zeroize();
    }
}

pub(crate) struct ConflictState {
    pub(crate) op_id: u64,
    pub(crate) info: ConflictInfo,
    pub(crate) response: Sender<ConflictResponse>,
    pub(crate) apply_to_all: bool,
}

pub(crate) struct CloseConfirmationState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    #[default]
    Appearance,
    Files,
    Integrations,
    QuickAccess,
    Updates,
}

/// Mantiene el foco dentro del modal y dibuja un anillo visible en el control
/// activo. Si Tab o las flechas llevan el foco fuera, lo devuelve al primero.
#[derive(Default)]
struct ModalFocus {
    first: Option<egui::Id>,
}

impl ModalFocus {
    fn set_first(&mut self, response: &egui::Response) {
        if self.first.is_none() {
            self.first = Some(response.id);
        }
    }

    fn finish(&self, ui: &egui::Ui) {
        if egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        let modal_rect = ui.min_rect().expand(8.0);
        let focused = ui.memory(|memory| memory.focused());
        let focused_response = focused.and_then(|id| ui.ctx().read_response(id));
        let inside = focused_response
            .as_ref()
            .is_some_and(|response| modal_rect.contains(response.rect.center()));

        if !inside && let Some(first) = self.first {
            ui.memory_mut(|memory| memory.request_focus(first));
        }

        if let Some(response) = focused_response
            && inside
            && response.rect.is_positive()
        {
            ui.painter().rect_stroke(
                response.rect.expand(2.0),
                egui::CornerRadius::same(5),
                egui::Stroke::new(1.6, ui.visuals().hyperlink_color),
                egui::StrokeKind::Outside,
            );
        }
    }
}

pub(crate) enum Dialog {
    Rename {
        path: PathBuf,
        input: String,
        error: Option<String>,
        focus: bool,
    },
    NewFolder {
        parent: PathBuf,
        input: String,
        existing_names_lower: HashSet<String>,
        focus: bool,
    },
    NewNotepadFile {
        parent: PathBuf,
        input: String,
        existing_names_lower: HashSet<String>,
        focus: bool,
    },
    ConnectNetwork {
        input: String,
        save: bool,
        error: Option<String>,
        focus: bool,
    },
    ConfirmDelete {
        paths: Vec<PathBuf>,
    },
    ConfirmTrashPurge {
        items: Vec<TrashItem>,
    },
    ConfirmTrashEmpty {
        count: usize,
    },
}

pub(crate) enum DialogSubmit {
    Rename { path: PathBuf, new_name: String },
    NewFolder { parent: PathBuf, name: String },
    NewNotepadFile { parent: PathBuf, name: String },
    ConnectNetwork { path: PathBuf, save: bool },
    ConfirmDelete { paths: Vec<PathBuf> },
    ConfirmTrashPurge { items: Vec<TrashItem> },
    ConfirmTrashEmpty,
}

fn select_name_range(ui: &egui::Ui, response: &egui::Response, text: &str, select_all: bool) {
    let end_chars = if select_all {
        text.chars().count()
    } else {
        match text.rfind('.') {
            Some(dot) if dot > 0 && dot + 1 < text.len() => text[..dot].chars().count(),
            _ => text.chars().count(),
        }
    };
    let mut state = egui::text_edit::TextEditState::load(ui.ctx(), response.id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(end_chars),
        )));
    state.store(ui.ctx(), response.id);
}

fn validate_create_name(
    input: &str,
    existing_names_lower: &HashSet<String>,
    exists_msg: &str,
) -> Option<String> {
    let trimmed = input.trim();
    if let Err(err) = fs_ops::validate_entry_name(trimmed) {
        return Some(err);
    }
    if existing_names_lower.contains(&trimmed.to_lowercase()) {
        return Some(exists_msg.to_owned());
    }
    None
}

fn property_card_row(ui: &mut egui::Ui, label: &str, value: &str, divider: bool) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(135.0, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(135.0);
                ui.label(RichText::new(label).size(12.5).weak());
            },
        );
        ui.add(egui::Label::new(RichText::new(value).size(13.0)).selectable(true));
    });
    if divider {
        ui.add_space(2.0);
        ui.separator();
        ui.add_space(2.0);
    }
}

impl YexApp {
    pub(crate) fn show_dialog(&mut self) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };

        let mut submit: Option<DialogSubmit> = None;
        let mut cancel = false;
        let dark_mode = self.dark_mode;
        let lang = self.lang;
        let s = lang.strings();
        let edit_background = text_edit_bg(dark_mode);

        let modal = egui::Modal::new(egui::Id::unique("yex_dialog")).show(
            &self.ctx,
            |ui| {
                ui.set_width(470.0);
                let mut modal_focus = ModalFocus::default();

                match &mut dialog {
                    Dialog::Rename {
                        path,
                        input,
                        error,
                        focus,
                    } => {
                        ui.heading(s.dlg_rename_title);
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(path.display().to_string()).size(11.5).weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("yex_rename_input")
                                .desired_width(f32::INFINITY)
                                .background_color(edit_background),
                        );
                        if *focus {
                            response.request_focus();
                            *focus = false;
                        }
                        modal_focus.set_first(&response);
                        if let Some(error) = error {
                            ui.add_space(4.0);
                            let color = ui.visuals().error_fg_color;
                            ui.label(RichText::new(error.as_str()).color(color));
                        }

                        let enter = ui.input(|input| input.key_pressed(Key::Enter));
                        let mut do_submit = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(s.dlg_rename_title).clicked() {
                                do_submit = true;
                            }
                            if ui.button(s.cancel).clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            match fs_ops::validate_entry_name(input) {
                                Ok(()) => {
                                    submit = Some(DialogSubmit::Rename {
                                        path: path.clone(),
                                        new_name: input.clone(),
                                    });
                                }
                                Err(message) => {
                                    *error = Some(message);
                                    response.request_focus();
                                }
                            }
                        }
                    }
                    Dialog::NewFolder {
                        parent,
                        input,
                        existing_names_lower,
                        focus,
                    } => {
                        ui.heading(s.dlg_new_folder_title);
                        ui.add_space(2.0);
                        ui.label(RichText::new(s.dlg_create_in).weak());
                        ui.add(
                            egui::Label::new(
                                RichText::new(parent.display().to_string())
                                    .size(11.5)
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("yex_new_folder_input")
                                .desired_width(f32::INFINITY)
                                .background_color(edit_background),
                        );
                        if *focus {
                            response.request_focus();
                            select_name_range(ui, &response, input, true);
                            *focus = false;
                        }
                        modal_focus.set_first(&response);

                        let validation_error = validate_create_name(
                            input,
                            existing_names_lower,
                            s.bulk_rename_conflict_exists,
                        );
                        if let Some(err) = &validation_error {
                            ui.add_space(4.0);
                            let color = ui.visuals().error_fg_color;
                            ui.label(RichText::new(err.as_str()).color(color));
                        }

                        let enter = ui.input(|input| input.key_pressed(Key::Enter));
                        let mut do_submit = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    validation_error.is_none(),
                                    egui::Button::new(s.dlg_create_folder),
                                )
                                .clicked()
                            {
                                do_submit = true;
                            }
                            if ui.button(s.cancel).clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            if validation_error.is_none() {
                                submit = Some(DialogSubmit::NewFolder {
                                    parent: parent.clone(),
                                    name: input.trim().to_owned(),
                                });
                            } else {
                                response.request_focus();
                            }
                        }
                    }
                    Dialog::NewNotepadFile {
                        parent,
                        input,
                        existing_names_lower,
                        focus,
                    } => {
                        ui.heading(s.dlg_new_notepad_title);
                        ui.add_space(2.0);
                        ui.label(RichText::new(s.dlg_create_in).weak());
                        ui.add(
                            egui::Label::new(
                                RichText::new(parent.display().to_string())
                                    .size(11.5)
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("yex_new_file_input")
                                .desired_width(f32::INFINITY)
                                .hint_text(s.dlg_new_file_hint)
                                .background_color(edit_background),
                        );
                        if *focus {
                            response.request_focus();
                            select_name_range(ui, &response, input, false);
                            *focus = false;
                        }
                        modal_focus.set_first(&response);

                        let validation_error = validate_create_name(
                            input,
                            existing_names_lower,
                            s.bulk_rename_conflict_exists,
                        );
                        if let Some(err) = &validation_error {
                            ui.add_space(4.0);
                            let color = ui.visuals().error_fg_color;
                            ui.label(RichText::new(err.as_str()).color(color));
                        }

                        let enter = ui.input(|input| input.key_pressed(Key::Enter));
                        let mut do_submit = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    validation_error.is_none(),
                                    egui::Button::new(s.dlg_create_and_edit),
                                )
                                .clicked()
                            {
                                do_submit = true;
                            }
                            if ui.button(s.cancel).clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            if validation_error.is_none() {
                                submit = Some(DialogSubmit::NewNotepadFile {
                                    parent: parent.clone(),
                                    name: input.trim().to_owned(),
                                });
                            } else {
                                response.request_focus();
                            }
                        }
                    }
                    Dialog::ConnectNetwork {
                        input,
                        save,
                        error,
                        focus,
                    } => {
                        ui.heading(s.dlg_connect_network_title);
                        ui.add_space(4.0);
                        ui.label(RichText::new(s.dlg_connect_network_desc).weak());
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("yex_network_input")
                                .desired_width(f32::INFINITY)
                                .hint_text(s.dlg_connect_network_hint)
                                .background_color(edit_background),
                        );
                        if *focus {
                            response.request_focus();
                            *focus = false;
                        }
                        modal_focus.set_first(&response);
                        if let Some(error) = error {
                            ui.add_space(4.0);
                            let color = ui.visuals().error_fg_color;
                            ui.label(RichText::new(error.as_str()).color(color));
                        }

                        ui.add_space(6.0);
                        ui.checkbox(save, s.dlg_connect_network_save);

                        let enter = ui.input(|input| input.key_pressed(Key::Enter));
                        let mut do_submit = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(s.dlg_connect_btn).clicked() {
                                do_submit = true;
                            }
                            if ui.button(s.cancel).clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            let normalized = network::normalize_path_input(input);
                            let path = PathBuf::from(&normalized);
                            if normalized.is_empty() || !network::is_unc_path(&path) {
                                *error = Some(s.dlg_connect_network_invalid.to_owned());
                                response.request_focus();
                            } else {
                                submit = Some(DialogSubmit::ConnectNetwork {
                                    path,
                                    save: *save,
                                });
                            }
                        }
                    }
                    Dialog::ConfirmDelete { paths } => {
                        let error_color = ui.visuals().error_fg_color;
                        ui.heading(s.dlg_delete_permanent_title);
                        ui.add_space(6.0);
                        ui.label(RichText::new(s.dlg_delete_permanent_warning).color(error_color));
                        ui.add_space(8.0);
                        ui.label(RichText::new(lang.count_elements(paths.len())).strong());
                        ui.add_space(4.0);

                        for path in paths.iter().take(6) {
                            let name = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            ui.add(egui::Label::new(RichText::new(format!("· {name}")).weak()).truncate());
                        }
                        if paths.len() > 6 {
                            ui.label(
                                RichText::new(lang.and_more_items(paths.len() - 6)).weak(),
                            );
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let confirm = ui.add(egui::Button::new(
                                RichText::new(s.dlg_delete_permanent_title).color(error_color),
                            ));
                            modal_focus.set_first(&confirm);
                            if confirm.clicked() {
                                submit = Some(DialogSubmit::ConfirmDelete {
                                    paths: paths.clone(),
                                });
                            }
                            if ui.button(s.cancel).clicked() {
                                cancel = true;
                            }
                        });
                    }
                    Dialog::ConfirmTrashPurge { items } => {
                        let error_color = ui.visuals().error_fg_color;
                        ui.heading(s.trash_confirm_title);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(lang.trash_confirm_delete_question(items.len()))
                                .color(error_color),
                        );
                        ui.add_space(8.0);
                        for item in items.iter().take(6) {
                            let name = item.name.to_string_lossy();
                            ui.add(
                                egui::Label::new(RichText::new(format!("· {name}")).weak())
                                    .truncate(),
                            );
                        }
                        if items.len() > 6 {
                            ui.label(
                                RichText::new(lang.and_more_items(items.len() - 6)).weak(),
                            );
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let confirm = ui.add(egui::Button::new(
                                RichText::new(s.trash_delete_permanent).color(error_color),
                            ));
                            modal_focus.set_first(&confirm);
                            if confirm.clicked() {
                                submit = Some(DialogSubmit::ConfirmTrashPurge {
                                    items: items.clone(),
                                });
                            }
                            if ui.button(s.cancel).clicked() {
                                cancel = true;
                            }
                        });
                    }
                    Dialog::ConfirmTrashEmpty { count } => {
                        let error_color = ui.visuals().error_fg_color;
                        ui.heading(s.trash_confirm_title);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(lang.trash_confirm_empty_question(*count))
                                .color(error_color),
                        );
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let confirm = ui.add(egui::Button::new(
                                RichText::new(s.trash_empty).color(error_color),
                            ));
                            modal_focus.set_first(&confirm);
                            if confirm.clicked() {
                                submit = Some(DialogSubmit::ConfirmTrashEmpty);
                            }
                            if ui.button(s.cancel).clicked() {
                                cancel = true;
                            }
                        });
                    }
                }
                modal_focus.finish(ui);
            },
        );

        if modal.should_close() {
            cancel = true;
        }

        if let Some(submit) = submit {
            self.execute_dialog_submit(submit);
        } else if !cancel {
            self.dialog = Some(dialog);
        }
    }

    pub(crate) fn execute_dialog_submit(&mut self, submit: DialogSubmit) {
        match submit {
            DialogSubmit::Rename { path, new_name } => {
                self.execute_rename(path, new_name);
            }
            DialogSubmit::NewFolder { parent, name } => {
                self.execute_create_folder(parent, name);
            }
            DialogSubmit::NewNotepadFile { parent, name } => {
                self.execute_create_file(parent, name);
            }
            DialogSubmit::ConnectNetwork { path, save } => {
                if save
                    && !self
                        .config
                        .network_links
                        .iter()
                        .any(|candidate| same_path(candidate, &path))
                {
                    self.config.network_links.push(path.clone());
                    self.config.save_async();
                }
                self.navigate_active(path);
            }
            DialogSubmit::ConfirmDelete { paths } => {
                self.execute_permanent_delete(paths);
            }
            DialogSubmit::ConfirmTrashPurge { items } => {
                self.execute_trash_purge(items);
            }
            DialogSubmit::ConfirmTrashEmpty => {
                self.execute_trash_empty();
            }
        }
    }

    pub(crate) fn show_settings(&mut self) {
        if !self.settings_open {
            return;
        }

        let mut close = false;
        let dark_mode = self.dark_mode;
        let lang = self.lang;
        let s = lang.strings();
        let mut theme = self.config.theme;
        let mut language = self.config.language;
        let mut show_hidden = self.config.show_hidden;
        let mut show_system = self.config.show_system;
        let mut hide_known_extensions = self.config.hide_known_extensions;
        let mut folders_first = self.config.folders_first;
        let mut view_mode = self.config.view_mode;
        let mut columns = self.config.columns;
        let mut restore_session = self.config.restore_session;
        let mut auto_check_updates = self.config.auto_check_updates;
        let mut check_updates_now = false;
        let mut open_update_dialog = false;
        let mut integrations = self.config.integrations.clone();
        let mut seven_zip_path = integrations.seven_zip.path.display().to_string();
        let mut notepad_path = integrations.notepad_plus_plus.path.display().to_string();
        let mut vlc_path = integrations.vlc.path.display().to_string();
        let mut defender_path = integrations.windows_defender.path.display().to_string();
        let mut vscode_path = integrations.vscode.path.display().to_string();
        let mut detect_integrations = false;
        let mut import_pins = false;
        let current_dir = self.active().current_dir().map(std::path::Path::to_path_buf);
        let pinned_before = self.config.favorites.clone();
        let mut pin_current = false;
        let mut remove_pin: Option<PathBuf> = None;
        let current_is_pinned = current_dir.as_ref().is_none_or(|dir| {
            self.config
                .favorites
                .iter()
                .any(|path| same_path(path, dir))
        });
        let mut section = self.settings_section;
        let available = self.available_integrations.clone();
        let detecting_integrations = self.detecting_integrations;
        let importing_pins = self.importing_pins;

        let modal = egui::Modal::new(egui::Id::unique("yex_settings")).show(
            &self.ctx,
            |ui| {
                ui.set_width(660.0);
                ui.set_min_height(460.0);
                let mut modal_focus = ModalFocus::default();

                ui.horizontal(|ui| {
                    ui.heading(s.settings_title);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if settings_close_button(ui, s.settings_close_label, s.settings_close_tooltip)
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);

                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(165.0, 410.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            for (value, icon, label) in [
                                (
                                    SettingsSection::Appearance,
                                    SettingsIcon::Appearance,
                                    s.settings_tab_appearance,
                                ),
                                (
                                    SettingsSection::Files,
                                    SettingsIcon::Files,
                                    s.settings_tab_files,
                                ),
                                (
                                    SettingsSection::Integrations,
                                    SettingsIcon::Integrations,
                                    s.settings_tab_integrations,
                                ),
                                (
                                    SettingsSection::QuickAccess,
                                    SettingsIcon::QuickAccess,
                                    s.settings_tab_quick_access,
                                ),
                                (
                                    SettingsSection::Updates,
                                    SettingsIcon::Updates,
                                    s.settings_tab_updates,
                                ),
                            ] {
                                let response =
                                    settings_tab_button(ui, icon, label, section == value);
                                if section == value {
                                    modal_focus.set_first(&response);
                                }
                                if response.clicked() {
                                    section = value;
                                }
                                ui.add_space(3.0);
                            }
                        },
                    );
                    ui.separator();
                    ui.allocate_ui_with_layout(
                        Vec2::new(445.0, 410.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("yex_settings_content")
                                .max_height(410.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    match section {
                                        SettingsSection::Appearance => {
                                            ui.label(
                                                RichText::new(s.settings_tab_appearance)
                                                    .strong()
                                                    .size(16.0),
                                            );
                                            ui.add_space(6.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                Self::settings_row_with_control(
                                                    ui,
                                                    s.settings_theme,
                                                    s.settings_theme_desc,
                                                    234.0,
                                                    true,
                                                    |ui| {
                                                        ui.allocate_ui_with_layout(
                                                            Vec2::new(222.0, 26.0),
                                                            Layout::left_to_right(Align::Center),
                                                            |ui| {
                                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                                let system = ui.add(
                                                                    egui::Button::new(
                                                                        s.settings_theme_system,
                                                                    )
                                                                    .selected(
                                                                        theme == ThemeMode::System,
                                                                    )
                                                                    .min_size(Vec2::new(
                                                                        76.0, 26.0,
                                                                    )),
                                                                );
                                                                modal_focus.set_first(&system);
                                                                if system.clicked() {
                                                                    theme = ThemeMode::System;
                                                                }
                                                                if ui
                                                                    .add(
                                                                        egui::Button::new(
                                                                            s.settings_theme_light,
                                                                        )
                                                                        .selected(
                                                                            theme
                                                                                == ThemeMode::Light,
                                                                        )
                                                                        .min_size(Vec2::new(
                                                                            66.0, 26.0,
                                                                        )),
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    theme = ThemeMode::Light;
                                                                }
                                                                if ui
                                                                    .add(
                                                                        egui::Button::new(
                                                                            s.settings_theme_dark,
                                                                        )
                                                                        .selected(
                                                                            theme
                                                                                == ThemeMode::Dark,
                                                                        )
                                                                        .min_size(Vec2::new(
                                                                            70.0, 26.0,
                                                                        )),
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    theme = ThemeMode::Dark;
                                                                }
                                                            },
                                                        );
                                                    },
                                                );
                                                Self::settings_row_with_control(
                                                    ui,
                                                    s.settings_default_view,
                                                    s.settings_default_view_desc,
                                                    166.0,
                                                    false,
                                                    |ui| {
                                                        egui::ComboBox::from_id_salt(
                                                            "yex_settings_view_mode",
                                                        )
                                                        .width(158.0)
                                                        .selected_text(
                                                            lang.view_mode_label(view_mode),
                                                        )
                                                        .show_ui(ui, |ui| {
                                                            for mode in ViewMode::ALL {
                                                                ui.selectable_value(
                                                                    &mut view_mode,
                                                                    mode,
                                                                    lang.view_mode_label(mode),
                                                                );
                                                            }
                                                        });
                                                    },
                                                );
                                            });

                                            ui.add_space(10.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                Self::settings_row_with_control(
                                                    ui,
                                                    s.settings_language,
                                                    s.settings_language_desc,
                                                    166.0,
                                                    false,
                                                    |ui| {
                                                        egui::ComboBox::from_id_salt(
                                                            "yex_settings_language",
                                                        )
                                                        .width(158.0)
                                                        .selected_text(
                                                            language.display_label(lang),
                                                        )
                                                        .show_ui(ui, |ui| {
                                                            for pref in LanguagePreference::ALL {
                                                                ui.selectable_value(
                                                                    &mut language,
                                                                    pref,
                                                                    pref.display_label(lang),
                                                                );
                                                            }
                                                        });
                                                    },
                                                );
                                            });
                                        }
                                        SettingsSection::Files => {
                                            ui.label(
                                                RichText::new(s.settings_tab_files)
                                                    .strong()
                                                    .size(16.0),
                                            );
                                            ui.add_space(6.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                Self::settings_row(
                                                    ui,
                                                    s.settings_show_hidden,
                                                    s.settings_show_hidden_desc,
                                                    true,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut show_hidden,
                                                            lang,
                                                        );
                                                    },
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.settings_show_system,
                                                    s.settings_show_system_desc,
                                                    true,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut show_system,
                                                            lang,
                                                        );
                                                    },
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.settings_hide_ext,
                                                    s.settings_hide_ext_desc,
                                                    true,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut hide_known_extensions,
                                                            lang,
                                                        );
                                                    },
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.settings_folders_first,
                                                    s.settings_folders_first_desc,
                                                    true,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut folders_first,
                                                            lang,
                                                        );
                                                    },
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.settings_restore_session,
                                                    s.settings_restore_session_desc,
                                                    false,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut restore_session,
                                                            lang,
                                                        );
                                                    },
                                                );
                                            });

                                            ui.add_space(10.0);
                                            ui.label(
                                                RichText::new(s.settings_details_columns)
                                                    .size(12.0)
                                                    .strong()
                                                    .weak(),
                                            );
                                            ui.add_space(4.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                Self::settings_row(
                                                    ui,
                                                    s.col_size,
                                                    s.settings_col_size_desc,
                                                    true,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut columns.size,
                                                            lang,
                                                        );
                                                    },
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.col_modified_long,
                                                    s.settings_col_modified_desc,
                                                    true,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut columns.modified,
                                                            lang,
                                                        );
                                                    },
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.col_created_long,
                                                    s.settings_col_created_desc,
                                                    true,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut columns.created,
                                                            lang,
                                                        );
                                                    },
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.col_kind,
                                                    s.settings_col_kind_desc,
                                                    false,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut columns.kind,
                                                            lang,
                                                        );
                                                    },
                                                );
                                            });
                                        }
                                        SettingsSection::Integrations => {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(s.settings_tab_integrations)
                                                        .strong()
                                                        .size(16.0),
                                                );
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if ui
                                                            .add_enabled(
                                                                !detecting_integrations,
                                                                egui::Button::new(
                                                                    if detecting_integrations {
                                                                        s.settings_detecting
                                                                    } else {
                                                                        s.settings_detect_programs
                                                                    },
                                                                ),
                                                            )
                                                            .clicked()
                                                        {
                                                            detect_integrations = true;
                                                        }
                                                    },
                                                );
                                            });
                                            ui.add_space(6.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                Self::integration_setting_row(
                                                    ui,
                                                    "7-Zip",
                                                    s.settings_7z_hint,
                                                    &mut integrations.seven_zip.enabled,
                                                    &mut seven_zip_path,
                                                    available.seven_zip_fm.is_some()
                                                        || available.seven_zip_g.is_some(),
                                                    dark_mode,
                                                    lang,
                                                    true,
                                                );
                                                Self::integration_setting_row(
                                                    ui,
                                                    "Notepad++",
                                                    "notepad++.exe",
                                                    &mut integrations.notepad_plus_plus.enabled,
                                                    &mut notepad_path,
                                                    available.notepad_plus_plus.is_some(),
                                                    dark_mode,
                                                    lang,
                                                    true,
                                                );
                                                Self::integration_setting_row(
                                                    ui,
                                                    "VLC",
                                                    "vlc.exe",
                                                    &mut integrations.vlc.enabled,
                                                    &mut vlc_path,
                                                    available.vlc.is_some(),
                                                    dark_mode,
                                                    lang,
                                                    true,
                                                );
                                                Self::integration_setting_row(
                                                    ui,
                                                    "Windows Defender",
                                                    "MpCmdRun.exe",
                                                    &mut integrations.windows_defender.enabled,
                                                    &mut defender_path,
                                                    available.windows_defender.is_some(),
                                                    dark_mode,
                                                    lang,
                                                    true,
                                                );
                                                Self::integration_setting_row(
                                                    ui,
                                                    "Visual Studio Code",
                                                    s.settings_vscode_hint,
                                                    &mut integrations.vscode.enabled,
                                                    &mut vscode_path,
                                                    available.vscode.is_some(),
                                                    dark_mode,
                                                    lang,
                                                    true,
                                                );
                                                Self::settings_row(
                                                    ui,
                                                    s.settings_windows_terminal,
                                                    s.settings_windows_terminal_desc,
                                                    false,
                                                    |ui| {
                                                        Self::toggle_switch(
                                                            ui,
                                                            &mut integrations.terminal,
                                                            lang,
                                                        );
                                                    },
                                                );
                                            });
                                        }
                                        SettingsSection::Updates => {
                                            ui.label(
                                                RichText::new(s.settings_tab_updates)
                                                    .strong()
                                                    .size(16.0),
                                            );
                                            ui.add_space(6.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                Self::settings_row(
                                                    ui,
                                                    s.settings_current_version,
                                                    s.settings_current_version_desc,
                                                    true,
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "v{}",
                                                                updater::CURRENT_VERSION
                                                            ))
                                                            .size(13.0)
                                                            .strong(),
                                                        );
                                                    },
                                                );
                                                Self::settings_row_with_control(
                                                    ui,
                                                    s.settings_repository,
                                                    s.settings_repository_desc,
                                                    185.0,
                                                    false,
                                                    |ui| {
                                                        ui.hyperlink_to(
                                                            "github.com/haritzmedina/yex",
                                                            updater::GITHUB_URL,
                                                        );
                                                    },
                                                );
                                            });

                                            ui.add_space(10.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                if updater::is_packaged_msix() {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(s.settings_msix_updates)
                                                                .size(13.0)
                                                                .weak(),
                                                        )
                                                        .wrap(),
                                                    );
                                                } else {
                                                    Self::settings_row(
                                                        ui,
                                                        s.settings_auto_check_updates,
                                                        s.settings_auto_check_updates_desc,
                                                        true,
                                                        |ui| {
                                                            Self::toggle_switch(
                                                                ui,
                                                                &mut auto_check_updates,
                                                                lang,
                                                            );
                                                        },
                                                    );

                                                    let busy = matches!(
                                                        self.update_status,
                                                        UpdateStatus::Checking
                                                            | UpdateStatus::Downloading
                                                    );
                                                    ui.horizontal(|ui| {
                                                        if ui
                                                            .add_enabled(
                                                                !busy,
                                                                egui::Button::new(if busy {
                                                                    s.settings_checking
                                                                } else {
                                                                    s.settings_check_now
                                                                }),
                                                            )
                                                            .clicked()
                                                        {
                                                            check_updates_now = true;
                                                        }
                                                        if let Some(info) = &self.update_info
                                                            && ui
                                                                .button(
                                                                    lang.update_to_version_button(
                                                                        &info.version,
                                                                    ),
                                                                )
                                                                .clicked()
                                                        {
                                                            open_update_dialog = true;
                                                        }
                                                    });

                                                    match &self.update_status {
                                                        UpdateStatus::Checking => {
                                                            ui.add_space(4.0);
                                                            ui.label(
                                                                RichText::new(
                                                                    s.settings_checking_status,
                                                                )
                                                                .size(12.0)
                                                                .weak(),
                                                            );
                                                        }
                                                        UpdateStatus::UpToDate => {
                                                            ui.add_space(4.0);
                                                            ui.label(
                                                                RichText::new(s.settings_up_to_date)
                                                                    .size(12.0)
                                                                    .weak(),
                                                            );
                                                        }
                                                        UpdateStatus::Downloading => {
                                                            ui.add_space(4.0);
                                                            ui.label(
                                                                RichText::new(
                                                                    s.settings_downloading_update,
                                                                )
                                                                .size(12.0)
                                                                .weak(),
                                                            );
                                                        }
                                                        UpdateStatus::Error(error) => {
                                                            ui.add_space(4.0);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(error)
                                                                        .size(12.0)
                                                                        .color(
                                                                            ui.visuals()
                                                                                .error_fg_color,
                                                                        ),
                                                                )
                                                                .wrap(),
                                                            );
                                                        }
                                                        UpdateStatus::Idle
                                                        | UpdateStatus::Available => {}
                                                    }
                                                }
                                            });
                                        }
                                        SettingsSection::QuickAccess => {
                                            ui.label(
                                                RichText::new(s.settings_tab_quick_access)
                                                    .strong()
                                                    .size(16.0),
                                            );
                                            ui.add_space(6.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    if ui
                                                        .add_enabled(
                                                            !importing_pins,
                                                            egui::Button::new(if importing_pins {
                                                                s.settings_importing
                                                            } else {
                                                                s.settings_import_windows
                                                            }),
                                                        )
                                                        .on_hover_text(
                                                            s.settings_import_windows_tooltip,
                                                        )
                                                        .clicked()
                                                    {
                                                        import_pins = true;
                                                    }
                                                    if ui
                                                        .add_enabled(
                                                            !current_is_pinned,
                                                            egui::Button::new(
                                                                s.settings_pin_current,
                                                            ),
                                                        )
                                                        .on_hover_text(
                                                            current_dir
                                                                .as_ref()
                                                                .map(|dir| dir.display().to_string())
                                                                .unwrap_or_default(),
                                                        )
                                                        .clicked()
                                                    {
                                                        pin_current = true;
                                                    }
                                                    if importing_pins {
                                                        ui.label(
                                                            RichText::new(s.settings_searching_pins)
                                                                .size(12.0)
                                                                .weak(),
                                                        );
                                                    }
                                                });
                                            });

                                            ui.add_space(10.0);
                                            ui.label(
                                                RichText::new(s.settings_pinned_folders)
                                                    .size(12.0)
                                                    .strong()
                                                    .weak(),
                                            );
                                            ui.add_space(4.0);
                                            card_frame(dark_mode).show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                if pinned_before.is_empty() {
                                                    ui.label(
                                                        RichText::new(s.settings_no_pinned_folders)
                                                            .size(12.5)
                                                            .weak(),
                                                    );
                                                } else {
                                                    egui::ScrollArea::vertical()
                                                        .id_salt("yex_settings_pins")
                                                        .max_height(240.0)
                                                        .auto_shrink([false, true])
                                                        .show(ui, |ui| {
                                                            let total = pinned_before.len();
                                                            for (index, path) in
                                                                pinned_before.iter().enumerate()
                                                            {
                                                                let label = path
                                                                    .file_name()
                                                                    .map(|name| {
                                                                        name.to_string_lossy()
                                                                            .into_owned()
                                                                    })
                                                                    .filter(|name| !name.is_empty())
                                                                    .unwrap_or_else(|| {
                                                                        path.display().to_string()
                                                                    });
                                                                let full_path =
                                                                    path.display().to_string();

                                                                ui.allocate_ui_with_layout(
                                                                    Vec2::new(
                                                                        ui.available_width(),
                                                                        40.0,
                                                                    ),
                                                                    Layout::left_to_right(
                                                                        Align::Center,
                                                                    ),
                                                                    |ui| {
                                                                        let (icon_rect, _) = ui
                                                                            .allocate_exact_size(
                                                                                Vec2::splat(22.0),
                                                                                egui::Sense::hover(
                                                                                ),
                                                                            );
                                                                        paint_entry_icon(
                                                                            ui.painter(),
                                                                            icon_rect,
                                                                            true,
                                                                            &label,
                                                                            dark_mode,
                                                                        );

                                                                        let text_width =
                                                                            (ui.available_width()
                                                                                - 78.0)
                                                                                .max(120.0);
                                                                        ui.vertical(|ui| {
                                                                            ui.set_max_width(
                                                                                text_width,
                                                                            );
                                                                            ui.spacing_mut()
                                                                                .item_spacing
                                                                                .y = 1.0;
                                                                            ui.add(
                                                                                egui::Label::new(
                                                                                    RichText::new(
                                                                                        &label,
                                                                                    )
                                                                                    .size(13.5)
                                                                                    .strong(),
                                                                                )
                                                                                .truncate(),
                                                                            );
                                                                            ui.add(
                                                                                egui::Label::new(
                                                                                    RichText::new(
                                                                                        &full_path,
                                                                                    )
                                                                                    .size(11.5)
                                                                                    .weak(),
                                                                                )
                                                                                .truncate(),
                                                                            )
                                                                            .on_hover_text(
                                                                                &full_path,
                                                                            );
                                                                        });

                                                                        ui.with_layout(
                                                                            Layout::right_to_left(
                                                                                Align::Center,
                                                                            ),
                                                                            |ui| {
                                                                                if ui
                                                                                    .add(
                                                                                        egui::Button::new(
                                                                                            RichText::new(s.remove)
                                                                                                .size(12.5),
                                                                                        )
                                                                                        .min_size(
                                                                                            Vec2::new(
                                                                                                60.0,
                                                                                                24.0,
                                                                                            ),
                                                                                        ),
                                                                                    )
                                                                                    .clicked()
                                                                                {
                                                                                    remove_pin =
                                                                                        Some(
                                                                                            path
                                                                                                .clone(),
                                                                                        );
                                                                                }
                                                                            },
                                                                        );
                                                                    },
                                                                );

                                                                if index + 1 < total {
                                                                    ui.add_space(2.0);
                                                                    ui.separator();
                                                                    ui.add_space(2.0);
                                                                }
                                                            }
                                                        });
                                                }
                                            });
                                        }
                                    }

                                    if let Some(notice) = &self.notice {
                                        ui.add_space(10.0);
                                        ui.separator();
                                        let color = if notice.is_error {
                                            ui.visuals().error_fg_color
                                        } else {
                                            ui.visuals().weak_text_color()
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&notice.text).color(color),
                                            )
                                            .wrap(),
                                        );
                                    }
                                });
                        },
                    );
                });

                modal_focus.finish(ui);
            },
        );

        if modal.should_close() {
            close = true;
        }

        self.settings_section = section;
        integrations.seven_zip.path = PathBuf::from(seven_zip_path.trim());
        integrations.notepad_plus_plus.path = PathBuf::from(notepad_path.trim());
        integrations.vlc.path = PathBuf::from(vlc_path.trim());
        integrations.windows_defender.path = PathBuf::from(defender_path.trim());
        integrations.vscode.path = PathBuf::from(vscode_path.trim());

        let mut changed = false;

        if theme != self.config.theme {
            self.config.theme = theme;
            if theme == ThemeMode::System {
                self.system_dark = detect_system_dark();
            }
            self.dark_mode = effective_dark(self.config.theme, self.system_dark);
            apply_theme(&self.ctx, self.dark_mode);
            crate::win_frame::apply_dark_mode(self.window_hwnd, self.dark_mode);
            changed = true;
        }

        if language != self.config.language {
            self.config.language = language;
            self.lang = Lang::resolve(language, self.system_lang);
            changed = true;
        }

        if hide_known_extensions != self.config.hide_known_extensions {
            self.config.hide_known_extensions = hide_known_extensions;
            changed = true;
        }

        if folders_first != self.config.folders_first {
            self.config.folders_first = folders_first;
            for tab in &mut self.tabs {
                tab.folders_first = folders_first;
                tab.rebuild_order();
                tab.rebuild_visible();
            }
            changed = true;
        }

        if view_mode != self.config.view_mode {
            self.config.view_mode = view_mode;
            changed = true;
        }

        if columns != self.config.columns {
            self.config.columns = columns;
            changed = true;
        }

        if restore_session != self.config.restore_session {
            self.config.restore_session = restore_session;
            changed = true;
        }

        if auto_check_updates != self.config.auto_check_updates {
            self.config.auto_check_updates = auto_check_updates;
            changed = true;
        }

        if integrations != self.config.integrations {
            self.config.integrations = integrations;
            self.refresh_available_integrations();
            changed = true;
        }

        if show_hidden != self.config.show_hidden || show_system != self.config.show_system {
            self.config.show_hidden = show_hidden;
            self.config.show_system = show_system;
            changed = true;
            self.reload_all_tabs_for_visibility();
        }

        if changed {
            self.config.save_async();
        }

        if check_updates_now {
            self.start_update_check(false);
        }
        if open_update_dialog {
            self.update_dialog_open = true;
        }

        if import_pins {
            self.import_windows_pins();
        }

        if detect_integrations {
            self.start_integration_detection(true);
        }

        if let Some(path) = remove_pin
            && self
                .config
                .favorites
                .iter()
                .any(|pinned| same_path(pinned, &path))
        {
            self.toggle_pin(path);
        }

        if pin_current
            && let Some(dir) = current_dir
            && !self
                .config
                .favorites
                .iter()
                .any(|pinned| same_path(pinned, &dir))
        {
            self.toggle_pin(dir);
        }

        if close {
            self.settings_open = false;
        }
    }

    fn toggle_switch(ui: &mut egui::Ui, value: &mut bool, lang: Lang) -> egui::Response {
        let (rect, mut response) =
            ui.allocate_exact_size(Vec2::new(40.0, 22.0), egui::Sense::click());
        if response.clicked() {
            *value = !*value;
            response.mark_changed();
        }
        let t = ui.ctx().animate_bool(response.id, *value);
        let fill = if *value {
            ui.visuals().selection.bg_fill
        } else if ui.visuals().dark_mode {
            Color32::from_rgb(58, 63, 72)
        } else {
            Color32::from_rgb(205, 210, 218)
        };
        let border = if *value {
            fill
        } else if ui.visuals().dark_mode {
            Color32::from_rgb(105, 112, 124)
        } else {
            Color32::from_rgb(160, 166, 176)
        };
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius::same(11), fill);
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(11),
            egui::Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let radius = 8.0;
        let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
        painter.circle_filled(egui::pos2(x, rect.center().y), radius, Color32::WHITE);
        let s = lang.strings();
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::CheckBox,
                true,
                *value,
                if *value { s.enabled } else { s.disabled },
            )
        });
        response
    }

    fn settings_row(
        ui: &mut egui::Ui,
        title: &str,
        description: &str,
        divider: bool,
        control: impl FnOnce(&mut egui::Ui),
    ) {
        Self::settings_row_with_control(ui, title, description, 56.0, divider, control);
    }

    fn settings_row_with_control(
        ui: &mut egui::Ui,
        title: &str,
        description: &str,
        control_width: f32,
        divider: bool,
        control: impl FnOnce(&mut egui::Ui),
    ) {
        ui.horizontal(|ui| {
            let text_width = (ui.available_width() - control_width - 12.0).max(140.0);
            ui.vertical(|ui| {
                ui.set_max_width(text_width);
                ui.label(RichText::new(title).size(13.0).strong());
                ui.add(
                    egui::Label::new(RichText::new(description).weak().size(11.5))
                        .wrap_mode(TextWrapMode::Wrap),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                control(ui);
            });
        });
        if divider {
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn integration_setting_row(
        ui: &mut egui::Ui,
        title: &str,
        hint: &str,
        enabled: &mut bool,
        path: &mut String,
        detected: bool,
        dark_mode: bool,
        lang: Lang,
        divider: bool,
    ) {
        let s = lang.strings();
        ui.horizontal(|ui| {
            let text_width = (ui.available_width() - 150.0 - 12.0).max(140.0);
            ui.vertical(|ui| {
                ui.set_max_width(text_width);
                ui.label(RichText::new(title).size(13.0).strong());
                ui.add(
                    egui::Label::new(RichText::new(hint).weak().size(11.5))
                        .wrap_mode(TextWrapMode::Wrap),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                Self::toggle_switch(ui, enabled, lang);
                let (text, color) = if detected {
                    (s.settings_detected, Color32::from_rgb(86, 190, 120))
                } else {
                    (s.settings_not_found, ui.visuals().weak_text_color())
                };
                ui.label(RichText::new(text).color(color).size(11.5));
            });
        });
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(s.settings_path_label).weak().size(11.5));
            ui.add_sized(
                Vec2::new(340.0, 24.0),
                egui::TextEdit::singleline(path)
                    .font(egui::TextStyle::Monospace)
                    .hint_text(s.settings_exe_path_hint)
                    .background_color(text_edit_bg(dark_mode)),
            );
        });
        if divider {
            ui.add_space(5.0);
            ui.separator();
            ui.add_space(5.0);
        }
    }
    pub(crate) fn show_update_dialog(&mut self) {
        if !self.update_dialog_open {
            return;
        }
        let Some(info) = self.update_info.clone() else {
            self.update_dialog_open = false;
            return;
        };

        let mut close = false;
        let mut start_download = false;
        let lang = self.lang;
        let s = lang.strings();
        let downloading = matches!(self.update_status, UpdateStatus::Downloading);
        let download_error = match &self.update_status {
            UpdateStatus::Error(error) => Some(error.clone()),
            _ => None,
        };

        let modal = egui::Modal::new(egui::Id::unique("yex_update")).show(&self.ctx, |ui| {
            ui.set_width(560.0);
            let mut modal_focus = ModalFocus::default();

            ui.heading(lang.update_available_title(&info.tag));
            ui.add_space(2.0);
            ui.label(
                RichText::new(lang.update_version_comparison(
                    updater::CURRENT_VERSION,
                    &info.version,
                ))
                .weak(),
            );
            if info.asset_size > 0 {
                ui.label(
                    RichText::new(lang.update_download_size(&format_size(info.asset_size)))
                        .weak()
                        .size(10.0),
                );
            }
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .id_salt("yex_update_notes")
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let notes = if info.notes.trim().is_empty() {
                        s.update_no_notes
                    } else {
                        info.notes.trim()
                    };
                    ui.add(egui::Label::new(RichText::new(notes).size(11.5)).wrap());
                });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            if downloading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(s.settings_downloading_update).weak());
                });
            } else if let Some(error) = &download_error {
                ui.add(
                    egui::Label::new(RichText::new(error).color(ui.visuals().error_fg_color))
                        .wrap(),
                );
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let update = ui.add_enabled(
                    !downloading,
                    egui::Button::new(if downloading {
                        s.update_downloading
                    } else {
                        s.update_apply_restart
                    }),
                );
                modal_focus.set_first(&update);
                if update.clicked() {
                    start_download = true;
                }
                if ui.button(s.cancel).clicked() {
                    close = true;
                }
            });

            modal_focus.finish(ui);
        });

        if modal.should_close() {
            close = true;
        }
        if start_download {
            self.start_update_download(info);
        }
        if close {
            self.update_dialog_open = false;
        }
    }

    pub(crate) fn show_properties(&mut self) {
        let Some(properties) = &self.properties else {
            return;
        };

        let mut close = false;
        let mut copy_path = false;
        let mut windows_properties = false;
        let dark_mode = self.dark_mode;
        let lang = self.lang;
        let s = lang.strings();
        let all_paths = properties.paths.clone();
        let is_multi = all_paths.len() >= 2;
        let properties_path = all_paths.first().cloned().unwrap_or_default();
        let full_path = properties_path.display().to_string();
        let name = properties_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| full_path.clone());
        let is_dir_hint = properties
            .data
            .as_ref()
            .map(|data| data.is_dir || data.disk.is_some())
            .unwrap_or_else(|| properties_path.extension().is_none());

        let modal = egui::Modal::new(egui::Id::unique("yex_properties")).show(&self.ctx, |ui| {
            ui.set_width(580.0);
            let mut modal_focus = ModalFocus::default();
            ui.heading(s.properties);
            ui.add_space(8.0);

            if is_multi {
                let header_title = properties
                    .multi
                    .as_ref()
                    .map(|m| lang.count_files_and_folders(m.selected_files, m.selected_folders))
                    .unwrap_or_else(|| lang.count_elements(all_paths.len()));
                let header_subtitle = properties
                    .multi
                    .as_ref()
                    .and_then(|m| m.common_location.as_ref())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| s.props_multiple_locations.to_owned());
                let icon_is_dir = properties
                    .multi
                    .as_ref()
                    .is_some_and(|m| matches!(m.kind, MultiKind::FoldersOnly));

                card_frame(dark_mode).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (icon_box, _) =
                            ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
                        ui.painter().rect_filled(
                            icon_box,
                            egui::CornerRadius::same(8),
                            surface_base(dark_mode),
                        );
                        ui.painter().rect_stroke(
                            icon_box,
                            egui::CornerRadius::same(8),
                            egui::Stroke::new(1.0, border_color(dark_mode)),
                            egui::StrokeKind::Inside,
                        );
                        paint_entry_icon(
                            ui.painter(),
                            icon_box.shrink(7.0),
                            icon_is_dir,
                            &header_title,
                            dark_mode,
                        );

                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(&header_title).size(15.5).strong());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&header_subtitle).size(11.5).weak(),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                        });
                    });
                });

                ui.add_space(10.0);

                if let Some(multi) = &properties.multi {
                    let kind_label = match &multi.kind {
                        MultiKind::FoldersOnly => s.kind_folder.to_owned(),
                        MultiKind::CommonExtension(ext) => {
                            lang.path_kind_label(&PathBuf::from(format!("item.{ext}")), false)
                        }
                        MultiKind::FilesWithoutExtension => s.kind_file.to_owned(),
                        MultiKind::Mixed => s.props_multiple_types.to_owned(),
                    };
                    let location_label = multi
                        .common_location
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| s.props_multiple_locations.to_owned());
                    let show_contents = multi.selected_folders > 0
                        || multi.total_files > multi.selected_files
                        || multi.total_folders > multi.selected_folders;

                    card_frame(dark_mode).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        property_card_row(ui, s.col_kind, &kind_label, true);
                        property_card_row(ui, s.props_location, &location_label, true);
                        property_card_row(
                            ui,
                            s.props_exact_size,
                            &lang.format_exact_size(multi.total_size),
                            true,
                        );
                        property_card_row(
                            ui,
                            s.props_size_on_disk,
                            &lang.format_exact_size(multi.size_on_disk),
                            show_contents || !multi.finished,
                        );
                        if show_contents {
                            property_card_row(
                                ui,
                                s.props_contents,
                                &lang.count_files_and_folders(
                                    multi.total_files,
                                    multi.total_folders,
                                ),
                                !multi.finished,
                            );
                        }
                        if !multi.finished {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new(s.props_calculating).size(12.0).weak());
                            });
                        }
                    });
                } else {
                    card_frame(dark_mode).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(s.props_calculating).size(13.0).weak());
                        });
                    });
                }
            } else {
                // Cabecera con icono vectorial, nombre y ruta seleccionable.
                card_frame(dark_mode).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (icon_box, _) =
                            ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
                        ui.painter().rect_filled(
                            icon_box,
                            egui::CornerRadius::same(8),
                            surface_base(dark_mode),
                        );
                        ui.painter().rect_stroke(
                            icon_box,
                            egui::CornerRadius::same(8),
                            egui::Stroke::new(1.0, border_color(dark_mode)),
                            egui::StrokeKind::Inside,
                        );
                        paint_entry_icon(
                            ui.painter(),
                            icon_box.shrink(7.0),
                            is_dir_hint,
                            &name,
                            dark_mode,
                        );

                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(&name).size(15.5).strong());
                            ui.add(
                                egui::Label::new(RichText::new(&full_path).size(11.5).weak())
                                    .selectable(true)
                                    .wrap(),
                            );
                        });
                    });
                });

                ui.add_space(10.0);

                if properties.loading {
                    card_frame(dark_mode).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(s.props_calculating).size(13.0).weak());
                        });
                    });
                } else if let Some(error) = &properties.error {
                    card_frame(dark_mode).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(error)
                                .color(ui.visuals().error_fg_color)
                                .strong(),
                        );
                    });
                } else if let Some(data) = &properties.data {
                    // Tarjeta 1: Metadatos generales (Tipo, Tamaño, Contenido / Unidad).
                    card_frame(dark_mode).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let kind = if data.disk.is_some() {
                            s.kind_disk_drive.to_owned()
                        } else {
                            lang.path_kind_label(&data.path, data.is_dir)
                        };
                        property_card_row(ui, s.col_kind, &kind, true);

                        if let Some(disk) = &data.disk {
                            property_card_row(
                                ui,
                                s.props_total_capacity,
                                &format_size(disk.total),
                                true,
                            );
                            property_card_row(
                                ui,
                                s.props_used_space,
                                &format!(
                                    "{} ({:.1} %)",
                                    format_size(disk.used()),
                                    disk.used_fraction() * 100.0
                                ),
                                true,
                            );
                            property_card_row(
                                ui,
                                s.props_free_space,
                                &format_size(disk.available),
                                true,
                            );
                            ui.horizontal(|ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(135.0, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.set_min_width(135.0);
                                        ui.label(
                                            RichText::new(s.props_drive_usage).size(12.5).weak(),
                                        );
                                    },
                                );
                                ui.add(
                                    egui::ProgressBar::new(disk.used_fraction())
                                        .desired_width(ui.available_width())
                                        .desired_height(18.0)
                                        .text(format!("{:.1} %", disk.used_fraction() * 100.0)),
                                );
                            });
                        } else {
                            let has_contents = data.is_dir;
                            property_card_row(
                                ui,
                                s.props_exact_size,
                                &lang.format_exact_size(data.size),
                                has_contents,
                            );
                            if has_contents {
                                property_card_row(
                                    ui,
                                    s.props_contents,
                                    &lang.count_files_and_folders(data.files, data.folders),
                                    false,
                                );
                            }
                        }
                    });

                    ui.add_space(10.0);

                    // Tarjeta 2: Fechas y atributos.
                    card_frame(dark_mode).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        property_card_row(
                            ui,
                            s.col_created_short,
                            &format_full_datetime(data.created),
                            true,
                        );
                        property_card_row(
                            ui,
                            s.col_modified_short,
                            &format_full_datetime(data.modified),
                            true,
                        );
                        property_card_row(
                            ui,
                            s.props_accessed,
                            &format_full_datetime(data.accessed),
                            true,
                        );
                        property_card_row(
                            ui,
                            s.props_readonly,
                            lang.yes_no(data.readonly),
                            true,
                        );
                        property_card_row(ui, s.props_hidden, lang.yes_no(data.hidden), true);
                        property_card_row(ui, s.props_system, lang.yes_no(data.system), false);
                    });
                }
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let copy_button = ui.button(s.ctx_copy_path);
                modal_focus.set_first(&copy_button);
                if copy_button.clicked() {
                    copy_path = true;
                }
                if ui.button(s.props_windows_properties).clicked() {
                    windows_properties = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(s.close).clicked() {
                        close = true;
                    }
                });
            });
            modal_focus.finish(ui);
        });

        if modal.should_close() {
            close = true;
        }
        if copy_path {
            self.copy_paths_text(all_paths.clone());
        }
        if windows_properties {
            self.open_native_properties(all_paths);
        }
        if close {
            self.close_properties();
        }
    }

    pub(crate) fn show_defender_result(&mut self) {
        if self.defender_scanning
            || self.settings_open
            || self.properties.is_some()
            || self.dialog.is_some()
            || self.smb_login.is_some()
            || !self.conflicts.is_empty()
        {
            return;
        }
        let Some(state) = &self.defender_result else {
            return;
        };

        let mut close = false;
        let s = self.lang.strings();
        let modal =
            egui::Modal::new(egui::Id::unique("yex_defender_result")).show(&self.ctx, |ui| {
                ui.set_width(580.0);
                let mut modal_focus = ModalFocus::default();
                ui.heading("Windows Defender");
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(state.path.display().to_string())
                            .size(11.5)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(state.path.display().to_string());
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);

                match &state.result {
                    Ok(output) => {
                        ui.label(
                            RichText::new(s.defender_scan_ok)
                                .strong()
                                .color(ui.visuals().hyperlink_color),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("yex_defender_output")
                            .max_height(260.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(output).monospace().size(11.0))
                                        .wrap(),
                                );
                            });
                    }
                    Err(error) => {
                        ui.label(
                            RichText::new(s.defender_scan_err)
                                .strong()
                                .color(ui.visuals().error_fg_color),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("yex_defender_error")
                            .max_height(260.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(error)
                                            .monospace()
                                            .size(11.0)
                                            .color(ui.visuals().error_fg_color),
                                    )
                                    .wrap(),
                                );
                            });
                    }
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                let close_button = ui.button(s.close);
                modal_focus.set_first(&close_button);
                if close_button.clicked() {
                    close = true;
                }
                modal_focus.finish(ui);
            });

        if modal.should_close() {
            close = true;
        }
        if close {
            self.defender_result = None;
        }
    }

    pub(crate) fn show_smb_login(&mut self) {
        if !self.conflicts.is_empty() {
            return;
        }
        let Some(mut state) = self.smb_login.take() else {
            return;
        };

        let mut submit = false;
        let mut cancel = false;
        let lang = self.lang;
        let s = lang.strings();
        let edit_background = text_edit_bg(self.dark_mode);

        let modal = egui::Modal::new(egui::Id::unique("yex_smb_login")).show(&self.ctx, |ui| {
            ui.set_width(470.0);
            let mut modal_focus = ModalFocus::default();
            ui.heading(s.smb_title);
            ui.add_space(4.0);
            ui.label(RichText::new(lang.smb_server_prompt(&state.server)).weak());
            ui.add(
                egui::Label::new(
                    RichText::new(state.target.display().to_string())
                        .size(11.5)
                        .weak(),
                )
                .truncate(),
            )
            .on_hover_text(state.target.display().to_string());
            ui.add_space(8.0);

            ui.label(RichText::new(s.smb_user).strong());
            let user_response = ui.add(
                egui::TextEdit::singleline(&mut state.user)
                    .id_salt("yex_smb_user")
                    .desired_width(f32::INFINITY)
                    .hint_text(s.smb_user_hint)
                    .background_color(edit_background),
            );
            if state.focus {
                user_response.request_focus();
                state.focus = false;
            }
            modal_focus.set_first(&user_response);

            ui.add_space(6.0);
            ui.label(RichText::new(s.smb_password).strong());
            ui.add(
                egui::TextEdit::singleline(&mut state.password)
                    .id_salt("yex_smb_password")
                    .desired_width(f32::INFINITY)
                    .password(true)
                    .background_color(edit_background),
            );

            ui.add_space(6.0);
            ui.checkbox(&mut state.remember, s.smb_remember);

            if state.pending {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(s.smb_connecting).weak());
                });
            }
            if let Some(error) = &state.error {
                ui.add_space(4.0);
                let color = ui.visuals().error_fg_color;
                ui.add(egui::Label::new(RichText::new(error).color(color)).wrap());
            }

            let enter = ui.input(|input| input.key_pressed(Key::Enter));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!state.pending, egui::Button::new(s.dlg_connect_btn))
                    .clicked()
                {
                    submit = true;
                }
                if ui
                    .add_enabled(!state.pending, egui::Button::new(s.cancel))
                    .clicked()
                {
                    cancel = true;
                }
            });

            if enter && !state.pending {
                submit = true;
            }
            modal_focus.finish(ui);
        });

        if modal.should_close() && !state.pending {
            cancel = true;
        }

        if submit && !state.pending {
            state.pending = true;
            state.error = None;
            fs_ops::spawn_smb_connect(
                self.ctx.clone(),
                self.fs_tx.clone(),
                fs_ops::SmbConnectRequest {
                    tab_id: state.tab_id,
                    target: state.target.clone(),
                    remote: state.remote.clone(),
                    user: state.user.clone(),
                    password: state.password.clone(),
                    remember: state.remember,
                },
            );
        }

        if !cancel {
            self.smb_login = Some(state);
        }
    }

    pub(crate) fn show_conflict(&mut self) {
        let Some(mut state) = self.conflicts.pop_front() else {
            return;
        };

        let source_name = state
            .info
            .source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| state.info.source.display().to_string());
        let destination_name = state
            .info
            .destination
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| state.info.destination.display().to_string());

        let mut choice: Option<ConflictChoice> = None;
        let mut cancel = false;
        let lang = self.lang;
        let s = lang.strings();

        let modal = egui::Modal::new(egui::Id::unique("yex_conflict")).show(&self.ctx, |ui| {
            ui.set_width(640.0);
            let mut modal_focus = ModalFocus::default();
            ui.heading(s.conflict_title);
            ui.add_space(4.0);
            ui.label(RichText::new(lang.conflict_exists_message(&source_name)).strong());
            ui.add_space(8.0);

            egui::Grid::new("yex_conflict_grid")
                .num_columns(3)
                .spacing([18.0, 5.0])
                .striped(true)
                .show(ui, |ui| {
                    ui.label("");
                    ui.label(RichText::new(s.conflict_source).strong());
                    ui.label(RichText::new(s.conflict_destination).strong());
                    ui.end_row();

                    ui.label(RichText::new(s.conflict_file).weak());
                    ui.add(egui::Label::new(RichText::new(&source_name).monospace()).truncate())
                        .on_hover_text(state.info.source.display().to_string());
                    ui.add(
                        egui::Label::new(RichText::new(&destination_name).monospace()).truncate(),
                    )
                    .on_hover_text(state.info.destination.display().to_string());
                    ui.end_row();

                    ui.label(RichText::new(s.col_size).weak());
                    ui.label(format_size(state.info.source_size));
                    ui.label(format_size(state.info.destination_size));
                    ui.end_row();

                    ui.label(RichText::new(s.col_modified_short).weak());
                    ui.label(format_full_datetime(state.info.source_modified));
                    ui.label(format_full_datetime(state.info.destination_modified));
                    ui.end_row();
                });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let replace = ui.button(RichText::new(s.conflict_replace).strong());
                modal_focus.set_first(&replace);
                if replace.clicked() {
                    choice = Some(ConflictChoice::Replace);
                }
                if ui.button(s.conflict_skip).clicked() {
                    choice = Some(ConflictChoice::Skip);
                }
                if ui.button(s.conflict_keep_both).clicked() {
                    choice = Some(ConflictChoice::KeepBoth);
                }
            });

            ui.add_space(8.0);
            ui.checkbox(&mut state.apply_to_all, s.conflict_apply_all);

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            let cancel_button = ui.button(s.conflict_cancel_op);
            if cancel_button.clicked() {
                cancel = true;
            }

            let (replace_key, skip_key, keep_both_key, apply_all_key, escape_key) =
                ui.input(|input| {
                    (
                        input.key_pressed(Key::R),
                        input.key_pressed(Key::O),
                        input.key_pressed(Key::M),
                        input.key_pressed(Key::A),
                        input.key_pressed(Key::Escape),
                    )
                });
            if replace_key {
                choice = Some(ConflictChoice::Replace);
            }
            if skip_key {
                choice = Some(ConflictChoice::Skip);
            }
            if keep_both_key {
                choice = Some(ConflictChoice::KeepBoth);
            }
            if apply_all_key {
                state.apply_to_all = !state.apply_to_all;
            }
            if escape_key {
                cancel = true;
            }

            modal_focus.finish(ui);
        });

        if modal.should_close() {
            cancel = true;
        }
        if cancel {
            choice = Some(ConflictChoice::Cancel);
        }

        let Some(choice) = choice else {
            self.conflicts.push_front(state);
            return;
        };

        if choice == ConflictChoice::Cancel
            && let Some(operation) = &self.active_operation
            && operation.id == state.op_id
        {
            operation.cancel.store(true, AtomicOrdering::Relaxed);
        }

        let _ = state.response.send(ConflictResponse {
            choice,
            apply_to_all: state.apply_to_all,
        });
    }

    pub(crate) fn show_close_confirmation(&mut self) {
        if self.close_confirmation.is_none() {
            return;
        }

        let mut keep_open = false;
        let mut cancel_and_close = false;
        let mut background = false;
        let s = self.lang.strings();

        let modal =
            egui::Modal::new(egui::Id::unique("yex_close_confirmation")).show(&self.ctx, |ui| {
                ui.set_width(560.0);
                let mut modal_focus = ModalFocus::default();
                ui.heading(s.close_title);
                ui.add_space(6.0);
                ui.label(RichText::new(s.close_question).strong());
                ui.add_space(4.0);
                ui.label(RichText::new(s.close_bg_hint).weak().size(10.5));
                ui.add_space(10.0);

                let keep = ui.button(RichText::new(s.close_keep_open).strong());
                modal_focus.set_first(&keep);
                if keep.clicked() {
                    keep_open = true;
                }
                if ui.button(s.close_cancel_and_close).clicked() {
                    cancel_and_close = true;
                }
                if ui.button(s.close_continue_bg).clicked() {
                    background = true;
                }

                ui.add_space(4.0);
                ui.label(RichText::new(s.close_keyboard_hint).weak().size(10.0));
                modal_focus.finish(ui);
            });

        if modal.should_close() {
            keep_open = true;
        }

        if keep_open {
            self.close_confirmation = None;
            return;
        }

        if cancel_and_close {
            self.close_confirmation = None;
            for operation in &self.transfer_active {
                operation.cancel.store(true, AtomicOrdering::Relaxed);
            }
            self.transfer_queue.clear();
            while let Some(conflict) = self.conflicts.pop_front() {
                let _ = conflict.response.send(ConflictResponse {
                    choice: ConflictChoice::Cancel,
                    apply_to_all: false,
                });
            }
            self.close_when_operation_ends = true;
            if self.transfers_in_flight.load(AtomicOrdering::Acquire) == 0 {
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }

        if background {
            self.close_confirmation = None;
            while let Some(conflict) = self.conflicts.pop_front() {
                let _ = conflict.response.send(ConflictResponse {
                    choice: ConflictChoice::KeepBoth,
                    apply_to_all: true,
                });
            }
            self.close_when_operation_ends = false;
            self.continue_in_background();
        }
    }

    pub(crate) fn show_bulk_rename(&mut self) {
        let Some(mut state) = self.bulk_rename.take() else {
            return;
        };

        let lang = self.lang;
        let s = lang.strings();
        let dark_mode = self.dark_mode;
        let border = border_color(dark_mode);
        let mut close = false;
        let mut apply = false;

        let modal = egui::Modal::new(egui::Id::unique("yex_bulk_rename_modal"))
            .backdrop_color(Color32::from_black_alpha(120))
            .show(&self.ctx, |ui| {
                let modal_focus = ModalFocus::default();
                ui.set_width(560.0);

                ui.horizontal(|ui| {
                    ui.label(RichText::new(s.bulk_rename_title).size(16.0).strong());
                    ui.label(
                        RichText::new(format!("({})", lang.count_elements(state.sources.len())))
                            .weak()
                            .size(12.5),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if settings_close_button(ui, s.close, s.close).clicked() {
                            close = true;
                        }
                    });
                });
                ui.separator();
                ui.add_space(6.0);

                let mut options_changed = false;

                // Selector segmentado de dos modos excluyentes: Renombrar todos | Buscar y reemplazar
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (mode, label) in [
                        (BulkRenameMode::RenameAll, s.bulk_rename_mode_all),
                        (BulkRenameMode::FindReplace, s.bulk_rename_mode_find),
                    ] {
                        let selected = state.options.mode == mode;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(12.5)
                                .strong(),
                        )
                        .selected(selected)
                        .min_size(Vec2::new(150.0, 28.0));
                        if ui.add(btn).clicked() && !selected {
                            state.options.mode = mode;
                            state.focus_input = true;
                            options_changed = true;
                        }
                    }
                });

                ui.add_space(8.0);

                match state.options.mode {
                    BulkRenameMode::RenameAll => {
                        egui::Grid::new("yex_bulk_rename_all_grid")
                            .num_columns(2)
                            .spacing(Vec2::new(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.label(RichText::new(s.bulk_rename_base_name).size(12.5));
                                let base_edit = ui.add(
                                    egui::TextEdit::singleline(&mut state.options.base_name)
                                        .id_salt("yex_bulk_base_input")
                                        .hint_text(s.bulk_rename_base_hint)
                                        .desired_width(f32::INFINITY),
                                );
                                if state.focus_input {
                                    base_edit.request_focus();
                                    state.focus_input = false;
                                }
                                if base_edit.changed() {
                                    options_changed = true;
                                }
                                ui.end_row();

                                ui.label(RichText::new(s.bulk_rename_format).size(12.5));
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    for (fmt, label) in [
                                        (BulkNumberFormat::Attached, s.bulk_rename_fmt_attached),
                                        (BulkNumberFormat::Dash, s.bulk_rename_fmt_dash),
                                        (BulkNumberFormat::Parentheses, s.bulk_rename_fmt_parens),
                                    ] {
                                        if ui
                                            .selectable_label(
                                                state.options.number_format == fmt,
                                                RichText::new(label).size(12.5),
                                            )
                                            .clicked()
                                        {
                                            state.options.number_format = fmt;
                                            options_changed = true;
                                        }
                                    }
                                });
                                ui.end_row();

                                ui.label(RichText::new(s.bulk_rename_start_number).size(12.5));
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut state.options.start_number)
                                                .range(0..=99999)
                                                .speed(0.2),
                                        )
                                        .changed()
                                    {
                                        options_changed = true;
                                    }
                                    ui.add_space(16.0);
                                    ui.label(RichText::new(s.bulk_rename_padding).size(12.5));
                                    for (pad, label) in [(1u8, "1"), (2u8, "01"), (3u8, "001")] {
                                        if ui
                                            .selectable_label(
                                                state.options.zero_padding == pad,
                                                label,
                                            )
                                            .clicked()
                                        {
                                            state.options.zero_padding = pad;
                                            options_changed = true;
                                        }
                                    }
                                });
                                ui.end_row();
                            });
                    }
                    BulkRenameMode::FindReplace => {
                        egui::Grid::new("yex_bulk_find_replace_grid")
                            .num_columns(2)
                            .spacing(Vec2::new(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.label(RichText::new(s.bulk_rename_find).size(12.5));
                                let find_edit = ui.add(
                                    egui::TextEdit::singleline(&mut state.options.find)
                                        .id_salt("yex_bulk_find_input")
                                        .desired_width(f32::INFINITY),
                                );
                                if state.focus_input {
                                    find_edit.request_focus();
                                    state.focus_input = false;
                                }
                                if find_edit.changed() {
                                    options_changed = true;
                                }
                                ui.end_row();

                                ui.label(RichText::new(s.bulk_rename_replace).size(12.5));
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(&mut state.options.replace)
                                                .id_salt("yex_bulk_replace_input")
                                                .desired_width(290.0),
                                        )
                                        .changed()
                                    {
                                        options_changed = true;
                                    }
                                    if ui
                                        .checkbox(
                                            &mut state.options.case_sensitive,
                                            s.bulk_rename_case_sensitive,
                                        )
                                        .changed()
                                    {
                                        options_changed = true;
                                    }
                                });
                                ui.end_row();
                            });
                    }
                }

                if options_changed {
                    state.recompute();
                }

                ui.add_space(8.0);

                // Tabla de vista previa en tiempo real
                let error_color = ui.visuals().error_fg_color;
                let accent = ui.visuals().hyperlink_color;
                egui::Frame::NONE
                    .fill(surface_base(dark_mode))
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(240.0, 18.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(s.bulk_rename_preview_current)
                                            .size(11.5)
                                            .strong()
                                            .weak(),
                                    );
                                },
                            );
                            ui.label(RichText::new("→").weak().size(11.5));
                            ui.label(
                                RichText::new(s.bulk_rename_preview_new)
                                    .size(11.5)
                                    .strong()
                                    .weak(),
                            );
                        });
                        ui.separator();

                        egui::ScrollArea::vertical()
                            .id_salt("yex_bulk_rename_preview")
                            .max_height(210.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for row in &state.preview {
                                    ui.horizontal(|ui| {
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(240.0, 20.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&row.original_name)
                                                            .size(12.5)
                                                            .weak(),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                        ui.label(RichText::new("→").weak().size(12.0));
                                        match row.status {
                                            BulkRenameStatus::Unchanged => {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&row.new_name)
                                                            .size(12.5)
                                                            .weak(),
                                                    )
                                                    .truncate(),
                                                );
                                            }
                                            BulkRenameStatus::Changed => {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&row.new_name)
                                                            .size(12.5)
                                                            .color(accent),
                                                    )
                                                    .truncate(),
                                                );
                                            }
                                            BulkRenameStatus::Conflict(conflict) => {
                                                let reason = match conflict {
                                                    BulkRenameConflict::InvalidName => {
                                                        s.bulk_rename_conflict_invalid
                                                    }
                                                    BulkRenameConflict::DuplicateTarget => {
                                                        s.bulk_rename_conflict_duplicate
                                                    }
                                                    BulkRenameConflict::AlreadyExists => {
                                                        s.bulk_rename_conflict_exists
                                                    }
                                                };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!(
                                                            "{} ({reason})",
                                                            row.new_name
                                                        ))
                                                        .size(12.5)
                                                        .color(error_color),
                                                    )
                                                    .truncate(),
                                                );
                                            }
                                        }
                                    });
                                }
                            });
                    });

                let conflict_count = state
                    .preview
                    .iter()
                    .filter(|row| matches!(row.status, BulkRenameStatus::Conflict(_)))
                    .count();
                let changed_count = state
                    .preview
                    .iter()
                    .filter(|row| matches!(row.status, BulkRenameStatus::Changed))
                    .count();
                let can_apply = conflict_count == 0 && changed_count > 0;

                if ui.input(|input| input.key_pressed(Key::Escape)) {
                    close = true;
                } else if can_apply && ui.input(|input| input.key_pressed(Key::Enter)) {
                    apply = true;
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if conflict_count > 0 {
                        ui.label(
                            RichText::new(format!(
                                "{conflict_count} {}",
                                s.bulk_rename_conflict_duplicate
                            ))
                            .size(12.0)
                            .color(error_color),
                        );
                    } else if changed_count == 0 {
                        ui.label(RichText::new(s.bulk_rename_no_changes).size(12.0).weak());
                    } else {
                        ui.label(
                            RichText::new(lang.count_elements(changed_count))
                                .size(12.0)
                                .weak(),
                        );
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(can_apply, egui::Button::new(s.bulk_rename_apply))
                            .clicked()
                        {
                            apply = true;
                        }
                        if ui.button(s.cancel).clicked() {
                            close = true;
                        }
                    });
                });

                modal_focus.finish(ui);
            });

        if modal.should_close() {
            close = true;
        }

        if apply {
            let pairs: Vec<(PathBuf, PathBuf)> = state
                .preview
                .into_iter()
                .filter(|row| matches!(row.status, BulkRenameStatus::Changed))
                .map(|row| (row.original_path, row.new_path))
                .collect();
            if !pairs.is_empty() {
                bulk_rename::spawn_batch_rename(self.ctx.clone(), self.fs_tx.clone(), pairs);
            }
            return;
        }

        if !close {
            self.bulk_rename = Some(state);
        }
    }

    pub(crate) fn show_extract_archive(&mut self) {
        let Some(mut state) = self.extract_archive.take() else {
            return;
        };

        let s = self.lang.strings();
        let mut close = false;
        let mut submit = false;

        let modal = egui::Modal::new(egui::Id::unique("yex_extract_archive_modal"))
            .backdrop_color(Color32::from_black_alpha(120))
            .show(&self.ctx, |ui| {
                let modal_focus = ModalFocus::default();
                ui.set_width(460.0);

                ui.label(RichText::new(s.archive_extract_dest_title).size(15.5).strong());
                ui.add_space(6.0);

                let edit = ui.add(
                    egui::TextEdit::singleline(&mut state.target_input)
                        .hint_text(s.archive_extract_dest_hint)
                        .desired_width(f32::INFINITY),
                );
                if state.focus_input {
                    edit.request_focus();
                    state.focus_input = false;
                }

                let valid = !state.target_input.trim().is_empty();
                if ui.input(|input| input.key_pressed(Key::Escape)) {
                    close = true;
                } else if valid && ui.input(|input| input.key_pressed(Key::Enter)) {
                    submit = true;
                }

                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(valid, egui::Button::new(s.archive_extract_action))
                        .clicked()
                    {
                        submit = true;
                    }
                    if ui.button(s.cancel).clicked() {
                        close = true;
                    }
                });

                modal_focus.finish(ui);
            });

        if modal.should_close() {
            close = true;
        }

        if submit {
            let target_dir = PathBuf::from(state.target_input.trim());
            self.archive_busy = true;
            crate::archive::spawn_extract(
                self.ctx.clone(),
                self.archive_tx.clone(),
                state.archive_path,
                state.selected_inner_paths,
                target_dir,
            );
            return;
        }

        if !close {
            self.extract_archive = Some(state);
        }
    }

    pub(crate) fn show_palette(&mut self) {
        let Some(mut state) = self.palette.take() else {
            return;
        };

        let lang = self.lang;
        let s = lang.strings();
        let dark_mode = self.dark_mode;
        let border = border_color(dark_mode);
        let raised = surface_raised(dark_mode);
        let style = self.ctx.style_of(if dark_mode {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let selection_fill = style.visuals.selection.bg_fill;
        let hover_fill = style.visuals.widgets.hovered.weak_bg_fill;
        let accent = style.visuals.hyperlink_color;
        let window_shadow = style.visuals.window_shadow;

        let mut close = false;
        let mut execute_action: Option<PaletteAction> = None;

        // Navegación por teclado antes de renderizar la lista
        let escape = self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        let down = self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown));
        let up = self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp));
        let enter = self.ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));

        if escape {
            close = true;
        }
        if !state.filtered.is_empty() {
            if down {
                state.selected = (state.selected + 1) % state.filtered.len();
            }
            if up {
                state.selected = if state.selected == 0 {
                    state.filtered.len() - 1
                } else {
                    state.selected - 1
                };
            }
            if enter && let Some(&entry_idx) = state.filtered.get(state.selected) {
                execute_action = Some(state.entries[entry_idx].action.clone());
            }
        }

        let screen = self.ctx.content_rect();
        // Scrim clicable fuera del modal para cerrar al hacer clic fuera
        egui::Area::new(egui::Id::unique("yex_palette_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(&self.ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    Color32::from_black_alpha(if dark_mode { 110 } else { 70 }),
                );
                if resp.clicked() {
                    close = true;
                }
            });

        let palette_width = 540.0_f32.min((screen.width() - 32.0).max(320.0));
        let top_y = screen.top() + (screen.height() * 0.12).clamp(48.0, 110.0);
        let left_x = screen.center().x - palette_width * 0.5;
        let empty_initial = state.filtered.is_empty();
        let palette_size = egui::vec2(
            palette_width,
            palette_total_height(state.filtered.len(), empty_initial),
        );
        let inner_width =
            palette_width - 2.0 * (PALETTE_FRAME_MARGIN + PALETTE_FRAME_STROKE);

        egui::Area::new(egui::Id::unique("yex_palette_card"))
            .order(egui::Order::Tooltip)
            .fixed_pos(egui::pos2(left_x, top_y))
            .show(&self.ctx, |ui| {
                ui.set_min_size(palette_size);
                ui.set_max_size(palette_size);
                egui::Frame::NONE
                    .fill(raised)
                    .stroke(Stroke::new(PALETTE_FRAME_STROKE, border))
                    .corner_radius(egui::CornerRadius::same(10))
                    .shadow(window_shadow)
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(inner_width);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // Caja de búsqueda superior
                        let input_frame = egui::Frame::NONE
                            .fill(text_edit_bg(dark_mode))
                            .stroke(Stroke::new(1.0, accent.gamma_multiply(0.85)))
                            .corner_radius(egui::CornerRadius::same(7))
                            .inner_margin(Margin::symmetric(10, 7));

                        let edit_resp = input_frame
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.set_min_height(
                                        PALETTE_SEARCH_BOX_HEIGHT - 2.0 * (7.0 + 1.0),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut state.query)
                                            .id_salt("yex_palette_query")
                                            .frame(egui::Frame::NONE)
                                            .font(egui::FontId::proportional(14.0))
                                            .hint_text(s.palette_placeholder)
                                            .desired_width(f32::INFINITY),
                                    )
                                })
                                .inner
                            })
                            .inner;

                        if state.focus_input {
                            edit_resp.request_focus();
                            state.focus_input = false;
                        }
                        if edit_resp.changed() {
                            state.filtered = palette::filter_and_rank(&state.entries, &state.query);
                            state.selected = 0;
                        }

                        let empty = state.filtered.is_empty();
                        let list_height = if empty {
                            PALETTE_EMPTY_LIST_HEIGHT
                        } else {
                            palette_list_height(state.filtered.len())
                        };
                        let total_height = palette_total_height(state.filtered.len(), empty);
                        let content_height = total_height
                            - 2.0 * (PALETTE_FRAME_MARGIN + PALETTE_FRAME_STROKE);
                        ui.set_min_size(egui::vec2(inner_width, content_height));
                        ui.set_max_size(egui::vec2(inner_width, content_height));

                        ui.add_space(PALETTE_SEARCH_GAP);

                        if empty {
                            ui.add_space(16.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new(s.palette_empty).weak().size(13.0));
                            });
                            ui.add_space(16.0);
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("yex_palette_results")
                                .min_scrolled_height(list_height)
                                .max_height(list_height)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = PALETTE_ROW_GAP;
                                    for (pos, &entry_idx) in state.filtered.iter().enumerate() {
                                        let entry = &state.entries[entry_idx];
                                        let is_selected = pos == state.selected;
                                        let (row_rect, response) = ui.allocate_exact_size(
                                            Vec2::new(ui.available_width(), PALETTE_ROW_HEIGHT),
                                            Sense::click(),
                                        );

                                        if is_selected {
                                            ui.painter().rect_filled(
                                                row_rect,
                                                egui::CornerRadius::same(6),
                                                selection_fill,
                                            );
                                            if down || up {
                                                response.scroll_to_me(Some(Align::Center));
                                            }
                                        } else if response.hovered() {
                                            ui.painter().rect_filled(
                                                row_rect,
                                                egui::CornerRadius::same(6),
                                                hover_fill,
                                            );
                                        }

                                        // Icono de categoría a la izquierda
                                        let icon_rect = egui::Rect::from_center_size(
                                            egui::pos2(row_rect.left() + 18.0, row_rect.center().y),
                                            Vec2::splat(16.0),
                                        );
                                        let icon_color = if is_selected {
                                            accent
                                        } else {
                                            ui.visuals().weak_text_color()
                                        };
                                        paint_palette_icon(
                                            ui.painter(),
                                            icon_rect,
                                            entry.category,
                                            icon_color,
                                        );

                                        // Atajo alineado a la derecha
                                        let mut right_limit = row_rect.right() - 10.0;
                                        if !entry.shortcut.is_empty() {
                                            let badge_galley = ui.painter().layout_no_wrap(
                                                entry.shortcut.to_owned(),
                                                egui::FontId::monospace(11.0),
                                                ui.visuals().weak_text_color(),
                                            );
                                            let badge_w = badge_galley.size().x + 10.0;
                                            let badge_rect = egui::Rect::from_center_size(
                                                egui::pos2(
                                                    right_limit - badge_w * 0.5,
                                                    row_rect.center().y,
                                                ),
                                                Vec2::new(badge_w, 20.0),
                                            );
                                            ui.painter().rect_filled(
                                                badge_rect,
                                                egui::CornerRadius::same(4),
                                                surface_base(dark_mode),
                                            );
                                            ui.painter().rect_stroke(
                                                badge_rect,
                                                egui::CornerRadius::same(4),
                                                Stroke::new(1.0, border.gamma_multiply(0.7)),
                                                egui::StrokeKind::Inside,
                                            );
                                            ui.painter().galley(
                                                egui::pos2(
                                                    badge_rect.center().x
                                                        - badge_galley.size().x * 0.5,
                                                    badge_rect.center().y
                                                        - badge_galley.size().y * 0.5,
                                                ),
                                                badge_galley,
                                                ui.visuals().weak_text_color(),
                                            );
                                            right_limit = badge_rect.left() - 8.0;
                                        }

                                        // Título y subtítulo
                                        let text_left = row_rect.left() + 34.0;
                                        let text_width = (right_limit - text_left).max(40.0);
                                        let text_clip = egui::Rect::from_min_max(
                                            egui::pos2(text_left, row_rect.top()),
                                            egui::pos2(right_limit, row_rect.bottom()),
                                        );
                                        let mut title_job = egui::text::LayoutJob::single_section(
                                            entry.title.clone(),
                                            egui::TextFormat {
                                                font_id: egui::FontId::proportional(13.0),
                                                color: ui.visuals().strong_text_color(),
                                                ..Default::default()
                                            },
                                        );
                                        title_job.wrap = egui::text::TextWrapping {
                                            max_width: text_width,
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        let title_galley = ui.painter().layout_job(title_job);
                                        ui.painter().with_clip_rect(text_clip).galley(
                                            egui::pos2(text_left, row_rect.top() + 5.0),
                                            title_galley,
                                            ui.visuals().strong_text_color(),
                                        );

                                        let cat_label = match entry.category {
                                            PaletteCategory::Tab => s.palette_cat_tab,
                                            PaletteCategory::Drive => s.palette_cat_drive,
                                            PaletteCategory::QuickAccess => s.palette_cat_quick,
                                            PaletteCategory::Recent => s.palette_cat_recent,
                                            PaletteCategory::Action => s.palette_cat_action,
                                            PaletteCategory::Option => s.palette_cat_option,
                                        };
                                        let sub_text = if entry.subtitle.is_empty() {
                                            cat_label.to_owned()
                                        } else {
                                            format!("{cat_label} · {}", entry.subtitle)
                                        };
                                        let mut sub_job = egui::text::LayoutJob::single_section(
                                            sub_text,
                                            egui::TextFormat {
                                                font_id: egui::FontId::proportional(11.5),
                                                color: ui.visuals().weak_text_color(),
                                                ..Default::default()
                                            },
                                        );
                                        sub_job.wrap = egui::text::TextWrapping {
                                            max_width: text_width,
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        let sub_galley = ui.painter().layout_job(sub_job);
                                        ui.painter().with_clip_rect(text_clip).galley(
                                            egui::pos2(text_left, row_rect.top() + 23.0),
                                            sub_galley,
                                            ui.visuals().weak_text_color(),
                                        );

                                        if response.clicked() {
                                            execute_action = Some(entry.action.clone());
                                        }
                                    }
                                });
                        }
                    });
            });

        if let Some(action) = execute_action {
            self.execute_palette_action(action);
            return;
        }

        if !close {
            self.palette = Some(state);
        }
    }
}

pub(crate) struct BulkRenameState {
    pub(crate) sources: Vec<BulkRenameSource>,
    pub(crate) existing_names_lower: HashSet<String>,
    pub(crate) options: BulkRenameOptions,
    pub(crate) preview: Vec<BulkRenamePreviewRow>,
    pub(crate) focus_input: bool,
}

impl BulkRenameState {
    pub(crate) fn new(
        sources: Vec<BulkRenameSource>,
        existing_names_lower: HashSet<String>,
    ) -> Self {
        let options = BulkRenameOptions::default();
        let preview = bulk_rename::compute_preview(&sources, &options, &existing_names_lower);
        Self {
            sources,
            existing_names_lower,
            options,
            preview,
            focus_input: true,
        }
    }

    pub(crate) fn recompute(&mut self) {
        self.preview = bulk_rename::compute_preview(
            &self.sources,
            &self.options,
            &self.existing_names_lower,
        );
    }
}

pub(crate) struct ExtractArchiveState {
    pub(crate) archive_path: PathBuf,
    pub(crate) selected_inner_paths: Option<Vec<String>>,
    pub(crate) target_input: String,
    pub(crate) focus_input: bool,
}

pub(crate) struct PaletteState {
    pub(crate) query: String,
    pub(crate) entries: Vec<PaletteEntry>,
    pub(crate) filtered: Vec<usize>,
    pub(crate) selected: usize,
    pub(crate) focus_input: bool,
}

impl PaletteState {
    pub(crate) fn new(entries: Vec<PaletteEntry>) -> Self {
        let filtered = (0..entries.len()).collect();
        Self {
            query: String::new(),
            entries,
            filtered,
            selected: 0,
            focus_input: true,
        }
    }
}

fn paint_palette_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    category: PaletteCategory,
    color: Color32,
) {
    match category {
        PaletteCategory::Drive => paint_link_icon(LinkIcon::Drive, painter, rect, color),
        PaletteCategory::QuickAccess => paint_link_icon(LinkIcon::Favorite, painter, rect, color),
        PaletteCategory::Recent => paint_link_icon(LinkIcon::Home, painter, rect, color),
        PaletteCategory::Tab => {
            let r = rect.shrink(2.0);
            painter.rect_stroke(
                r,
                egui::CornerRadius::same(2),
                Stroke::new(1.3, color),
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [egui::pos2(r.left(), r.top() + 4.0), egui::pos2(r.right(), r.top() + 4.0)],
                Stroke::new(1.2, color),
            );
        }
        PaletteCategory::Action => {
            let c = rect.center();
            let stroke = Stroke::new(1.4, color);
            painter.line_segment([egui::pos2(c.x - 4.0, c.y - 3.5), egui::pos2(c.x + 0.5, c.y)], stroke);
            painter.line_segment([egui::pos2(c.x + 0.5, c.y), egui::pos2(c.x - 4.0, c.y + 3.5)], stroke);
            painter.line_segment([egui::pos2(c.x + 1.5, c.y + 3.5), egui::pos2(c.x + 5.0, c.y + 3.5)], stroke);
        }
        PaletteCategory::Option => {
            let c = rect.center();
            let stroke = Stroke::new(1.3, color);
            painter.circle_stroke(c, 4.0, stroke);
            painter.circle_filled(c, 1.5, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_height_recovers_base_after_short_search() {
        let base_height = palette_total_height(10, false);
        assert_eq!(
            palette_list_height(10),
            palette_list_height(PALETTE_MAX_VISIBLE_ROWS)
        );
        assert_eq!(
            palette_list_height(PALETTE_MAX_VISIBLE_ROWS),
            PALETTE_MAX_VISIBLE_ROWS as f32 * PALETTE_ROW_HEIGHT
                + (PALETTE_MAX_VISIBLE_ROWS as f32 - 1.0) * PALETTE_ROW_GAP
        );

        let two_results_height = palette_total_height(2, false);
        assert!(two_results_height < base_height);
        assert_eq!(
            palette_list_height(2),
            2.0 * PALETTE_ROW_HEIGHT + PALETTE_ROW_GAP
        );

        assert_eq!(palette_total_height(10, false), base_height);
        assert_eq!(palette_total_height(12, false), base_height);
        assert_eq!(palette_list_height(1), PALETTE_ROW_HEIGHT);
    }
}
