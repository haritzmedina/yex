//! Diálogos y ventanas modales de la aplicación.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::Sender;

use eframe::egui::{self, Align, Key, Layout, RichText, TextStyle, Vec2};

use crate::app::HexplorerApp;
use crate::config::{ThemeMode, ViewMode};
use crate::fs_ops::{self, ConflictChoice, ConflictInfo, ConflictResponse, PropertiesData};
use crate::network;
use crate::ui::theme::{apply_theme, detect_system_dark, effective_dark, text_edit_bg};
use crate::util::{
    count_elements, count_noun, format_full_datetime, format_size, path_kind_label, same_path,
};

pub(crate) struct PropertiesState {
    pub(crate) request_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) loading: bool,
    pub(crate) data: Option<PropertiesData>,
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

pub(crate) struct ConflictState {
    pub(crate) op_id: u64,
    pub(crate) info: ConflictInfo,
    pub(crate) response: Sender<ConflictResponse>,
    pub(crate) apply_to_all: bool,
}

pub(crate) struct CloseConfirmationState;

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
        error: Option<String>,
        focus: bool,
    },
    NewNotepadFile {
        parent: PathBuf,
        input: String,
        error: Option<String>,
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
}

pub(crate) enum DialogSubmit {
    Rename { path: PathBuf, new_name: String },
    NewFolder { parent: PathBuf, name: String },
    NewNotepadFile { parent: PathBuf, name: String },
    ConnectNetwork { path: PathBuf, save: bool },
    ConfirmDelete { paths: Vec<PathBuf> },
}

fn integration_path_row(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    enabled: &mut bool,
    path: &mut String,
    dark_mode: bool,
) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.checkbox(enabled, RichText::new(title).strong());
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Ruta:").weak());
        ui.add_sized(
            Vec2::new(440.0, 24.0),
            egui::TextEdit::singleline(path)
                .font(TextStyle::Monospace)
                .hint_text("Ruta del ejecutable")
                .background_color(text_edit_bg(dark_mode)),
        );
    });
    ui.label(RichText::new(hint).weak().size(10.5));
}

fn yes_no(value: bool) -> &'static str {
    if value { "Sí" } else { "No" }
}

impl HexplorerApp {
    pub(crate) fn show_dialog(&mut self) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };

        let mut submit: Option<DialogSubmit> = None;
        let mut cancel = false;
        let dark_mode = self.dark_mode;
        let edit_background = text_edit_bg(dark_mode);

        let modal = egui::Modal::new(egui::Id::unique("hexplorer_dialog")).show(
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
                        ui.heading("Renombrar");
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(path.display().to_string())
                                    .monospace()
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("hexplorer_rename_input")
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
                            if ui.button("Renombrar").clicked() {
                                do_submit = true;
                            }
                            if ui.button("Cancelar").clicked() {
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
                    }                    Dialog::NewFolder {
                        parent,
                        input,
                        error,
                        focus,
                    } => {
                        ui.heading("Nueva carpeta");
                        ui.add_space(2.0);
                        ui.label(RichText::new("Se creará en:").weak());
                        ui.add(
                            egui::Label::new(
                                RichText::new(parent.display().to_string())
                                    .monospace()
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("hexplorer_new_folder_input")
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
                            if ui.button("Crear carpeta").clicked() {
                                do_submit = true;
                            }
                            if ui.button("Cancelar").clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            match fs_ops::validate_entry_name(input) {
                                Ok(()) => {
                                    submit = Some(DialogSubmit::NewFolder {
                                        parent: parent.clone(),
                                        name: input.clone(),
                                    });
                                }
                                Err(message) => {
                                    *error = Some(message);
                                    response.request_focus();
                                }
                            }
                        }
                    }
                    Dialog::NewNotepadFile {
                        parent,
                        input,
                        error,
                        focus,
                    } => {
                        ui.heading("Nuevo archivo con Notepad++");
                        ui.add_space(2.0);
                        ui.label(RichText::new("Se creará en:").weak());
                        ui.add(
                            egui::Label::new(
                                RichText::new(parent.display().to_string())
                                    .monospace()
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("hexplorer_new_file_input")
                                .desired_width(f32::INFINITY)
                                .hint_text("nombre.extensión")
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
                            if ui.button("Crear y editar").clicked() {
                                do_submit = true;
                            }
                            if ui.button("Cancelar").clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            match fs_ops::validate_entry_name(input) {
                                Ok(()) => {
                                    submit = Some(DialogSubmit::NewNotepadFile {
                                        parent: parent.clone(),
                                        name: input.clone(),
                                    });
                                }
                                Err(message) => {
                                    *error = Some(message);
                                    response.request_focus();
                                }
                            }
                        }
                    }
                    Dialog::ConnectNetwork {
                        input,
                        save,
                        error,
                        focus,
                    } => {
                        ui.heading("Conectar con la red");
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                r"Introduce una ruta UNC o una URL smb://, por ejemplo \\servidor\recurso.",
                            )
                            .weak(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("hexplorer_network_input")
                                .desired_width(f32::INFINITY)
                                .hint_text(r"\\servidor\recurso")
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
                        ui.checkbox(save, "Guardar en la barra lateral");

                        let enter = ui.input(|input| input.key_pressed(Key::Enter));
                        let mut do_submit = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Conectar").clicked() {
                                do_submit = true;
                            }
                            if ui.button("Cancelar").clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            let normalized = network::normalize_path_input(input);
                            let path = PathBuf::from(&normalized);
                            if normalized.is_empty() || !network::is_unc_path(&path) {
                                *error = Some(
                                    r"Introduce una ruta de red válida, por ejemplo \\servidor\recurso o smb://servidor/recurso."
                                        .to_owned(),
                                );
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
                        ui.heading("Eliminar permanentemente");
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Esta acción no se puede deshacer. Los elementos no se enviarán a la Papelera.",
                            )
                            .color(error_color),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new(count_elements(paths.len())).strong());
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
                                RichText::new(format!("… y {} más", paths.len() - 6)).weak(),
                            );
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let confirm = ui.add(egui::Button::new(
                                RichText::new("Eliminar permanentemente").color(error_color),
                            ));
                            modal_focus.set_first(&confirm);
                            if confirm.clicked() {
                                submit = Some(DialogSubmit::ConfirmDelete {
                                    paths: paths.clone(),
                                });
                            }
                            if ui.button("Cancelar").clicked() {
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
        }
    }

    pub(crate) fn show_settings(&mut self) {
        if !self.settings_open {
            return;
        }

        let mut close = false;
        let dark_mode = self.dark_mode;
        let mut theme = self.config.theme;
        let mut show_hidden = self.config.show_hidden;
        let mut show_system = self.config.show_system;
        let mut hide_known_extensions = self.config.hide_known_extensions;
        let mut view_mode = self.config.view_mode;
        let mut columns = self.config.columns;
        let mut integrations = self.config.integrations.clone();
        let mut seven_zip_path = integrations.seven_zip.path.display().to_string();
        let mut notepad_path = integrations.notepad_plus_plus.path.display().to_string();
        let mut vlc_path = integrations.vlc.path.display().to_string();
        let mut defender_path = integrations.windows_defender.path.display().to_string();
        let mut vscode_path = integrations.vscode.path.display().to_string();
        let mut detect_integrations = false;
        let mut import_pins = false;
        let current_dir = self.active().current_dir.clone();
        let pinned_before = self.config.favorites.clone();
        let mut pin_current = false;
        let mut remove_pin: Option<PathBuf> = None;
        let current_is_pinned = self
            .config
            .favorites
            .iter()
            .any(|path| same_path(path, &current_dir));

        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_settings")).show(&self.ctx, |ui| {
                ui.set_width(560.0);
                let mut modal_focus = ModalFocus::default();
                let scroll_height = (ui.ctx().content_rect().height() - 150.0).max(320.0);
                egui::ScrollArea::vertical()
                    .id_salt("hexplorer_settings_scroll")
                    .max_height(scroll_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                ui.heading("Ajustes");
                ui.add_space(8.0);

                ui.label(RichText::new("Tema").strong());
                ui.horizontal(|ui| {
                    let system_radio = ui.radio_value(&mut theme, ThemeMode::System, "Sistema");
                    modal_focus.set_first(&system_radio);
                    ui.radio_value(&mut theme, ThemeMode::Light, "Claro");
                    ui.radio_value(&mut theme, ThemeMode::Dark, "Oscuro");
                });
                if theme == ThemeMode::System {
                    ui.label(
                        RichText::new(
                            "Usa el tema claro u oscuro configurado actualmente en Windows.",
                        )
                        .weak()
                        .size(10.5),
                    );
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Visibilidad en Windows").strong());
                ui.checkbox(&mut show_hidden, "Mostrar archivos ocultos");
                ui.checkbox(&mut show_system, "Mostrar archivos protegidos del sistema");
                ui.checkbox(&mut hide_known_extensions, "Ocultar extensiones conocidas");

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Vista y columnas").strong());
                ui.horizontal(|ui| {
                    ui.label("Modo de vista:");
                    egui::ComboBox::from_id_salt("hexplorer_settings_view_mode")
                        .width(150.0)
                        .selected_text(view_mode.label())
                        .show_ui(ui, |ui| {
                            for mode in ViewMode::ALL {
                                ui.selectable_value(&mut view_mode, mode, mode.label());
                            }
                        });
                });
                ui.label(
                    RichText::new("Columnas en modo Detalles")
                        .size(11.0)
                        .weak(),
                );
                ui.checkbox(&mut columns.size, "Tamaño");
                ui.checkbox(&mut columns.modified, "Fecha de modificación");
                ui.checkbox(&mut columns.created, "Fecha de creación");
                ui.checkbox(&mut columns.kind, "Tipo");

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Integraciones").strong());
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.detecting_integrations,
                            egui::Button::new("Detectar programas"),
                        )
                        .clicked()
                    {
                        detect_integrations = true;
                    }
                    if self.detecting_integrations {
                        ui.spinner();
                        ui.label(RichText::new("Buscando programas instalados…").weak());
                    }
                });
                ui.label(
                    RichText::new(
                        "Se buscan rutas estándar, Program Files, LocalAppData y PATH. \
                         Solo se muestran en el menú contextual las integraciones activas \
                         cuyo ejecutable existe.",
                    )
                    .weak()
                    .size(10.5),
                );

                integration_path_row(
                    ui,
                    "7-Zip",
                    "Ruta a 7zFM.exe o 7zG.exe. Se usa el otro ejecutable del mismo directorio.",
                    &mut integrations.seven_zip.enabled,
                    &mut seven_zip_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "Notepad++",
                    "Ruta a notepad++.exe.",
                    &mut integrations.notepad_plus_plus.enabled,
                    &mut notepad_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "VLC",
                    "Ruta a vlc.exe.",
                    &mut integrations.vlc.enabled,
                    &mut vlc_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "Windows Defender",
                    "Ruta a MpCmdRun.exe.",
                    &mut integrations.windows_defender.enabled,
                    &mut defender_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "Visual Studio Code",
                    "Ruta a Code.exe o code.cmd.",
                    &mut integrations.vscode.enabled,
                    &mut vscode_path,
                    dark_mode,
                );
                ui.checkbox(
                    &mut integrations.terminal,
                    "Terminal de Windows (CMD y PowerShell)",
                );

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Accesos rápidos").strong());
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.importing_pins,
                            egui::Button::new(if self.importing_pins {
                                "Importando…"
                            } else {
                                "Importar de Windows"
                            }),
                        )
                        .on_hover_text(
                            "Lee una vez los accesos fijados en el Explorador de Windows",
                        )
                        .clicked()
                    {
                        import_pins = true;
                    }
                    if self.importing_pins {
                        ui.spinner();
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Carpetas fijadas").size(11.0).weak());
                if pinned_before.is_empty() {
                    ui.label(RichText::new("Todavía no hay carpetas fijadas.").weak());
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("hexplorer_settings_pins")
                        .max_height(150.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for path in &pinned_before {
                                ui.horizontal(|ui| {
                                    let label = path
                                        .file_name()
                                        .map(|name| name.to_string_lossy().into_owned())
                                        .filter(|name| !name.is_empty())
                                        .unwrap_or_else(|| path.display().to_string());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(label).monospace().size(10.5),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(path.display().to_string());
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            if ui.small_button("Quitar").clicked() {
                                                remove_pin = Some(path.clone());
                                            }
                                        },
                                    );
                                });
                            }
                        });
                }
                if ui
                    .add_enabled(
                        !current_is_pinned,
                        egui::Button::new("Fijar carpeta actual"),
                    )
                    .on_hover_text(current_dir.display().to_string())
                    .clicked()
                {
                    pin_current = true;
                }
                ui.label(
                    RichText::new(
                        "También puedes fijar o desfijar carpetas desde el menú contextual de la lista.",
                    )
                    .weak()
                    .size(10.5),
                );
                if let Some(notice) = &self.notice {
                    ui.add_space(4.0);
                    let color = if notice.is_error {
                        ui.visuals().error_fg_color
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.add(egui::Label::new(RichText::new(&notice.text).color(color)).wrap());
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                if ui.button("Cerrar").clicked() {
                    close = true;
                }
                    });
                modal_focus.finish(ui);
            });

        if modal.should_close() {
            close = true;
        }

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
            changed = true;
        }

        if hide_known_extensions != self.config.hide_known_extensions {
            self.config.hide_known_extensions = hide_known_extensions;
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
            && !self
                .config
                .favorites
                .iter()
                .any(|pinned| same_path(pinned, &current_dir))
        {
            self.toggle_pin(current_dir);
        }

        if close {
            self.settings_open = false;
        }
    }

    pub(crate) fn show_properties(&mut self) {
        let Some(properties) = &self.properties else {
            return;
        };

        let mut close = false;
        let mut copy_path = false;
        let mut windows_properties = false;
        let properties_path = properties.path.clone();
        let name = properties_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| properties_path.display().to_string());

        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_properties")).show(&self.ctx, |ui| {
                ui.set_width(610.0);
                let mut modal_focus = ModalFocus::default();
                ui.heading("Propiedades");
                ui.add_space(4.0);
                ui.label(RichText::new(name).size(15.0).strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(properties_path.display().to_string())
                            .monospace()
                            .size(10.5)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(properties_path.display().to_string());
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);

                if properties.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Calculando propiedades y tamaño…").weak());
                    });
                } else if let Some(error) = &properties.error {
                    ui.label(
                        RichText::new(error)
                            .color(ui.visuals().error_fg_color)
                            .strong(),
                    );
                } else if let Some(data) = &properties.data {
                    egui::Grid::new("hexplorer_properties_grid")
                        .num_columns(2)
                        .spacing([18.0, 7.0])
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label(RichText::new("Tipo").strong());
                            ui.label(if data.disk.is_some() {
                                "Unidad de disco".to_owned()
                            } else {
                                path_kind_label(&data.path, data.is_dir)
                            });
                            ui.end_row();

                            if let Some(disk) = &data.disk {
                                ui.label(RichText::new("Capacidad total").strong());
                                ui.label(format_size(disk.total));
                                ui.end_row();

                                ui.label(RichText::new("Espacio ocupado").strong());
                                ui.label(format!(
                                    "{} ({:.1} %)",
                                    format_size(disk.used()),
                                    disk.used_fraction() * 100.0
                                ));
                                ui.end_row();

                                ui.label(RichText::new("Espacio libre").strong());
                                ui.label(format_size(disk.available));
                                ui.end_row();

                                ui.label(RichText::new("Uso de la unidad").strong());
                                ui.add(
                                    egui::ProgressBar::new(disk.used_fraction())
                                        .desired_width(320.0)
                                        .text(format!("{:.1} %", disk.used_fraction() * 100.0)),
                                );
                                ui.end_row();
                            } else {
                                ui.label(RichText::new("Tamaño exacto").strong());
                                ui.label(format!(
                                    "{} bytes ({})",
                                    data.size,
                                    format_size(data.size)
                                ));
                                ui.end_row();
                            }

                            if data.is_dir && data.disk.is_none() {
                                ui.label(RichText::new("Contenido").strong());
                                ui.label(format!(
                                    "{} · {}",
                                    count_noun(data.files, "archivo", "archivos"),
                                    count_noun(data.folders, "carpeta", "carpetas")
                                ));
                                ui.end_row();
                            }

                            ui.label(RichText::new("Creado").strong());
                            ui.label(format_full_datetime(data.created));
                            ui.end_row();

                            ui.label(RichText::new("Modificado").strong());
                            ui.label(format_full_datetime(data.modified));
                            ui.end_row();

                            ui.label(RichText::new("Accedido").strong());
                            ui.label(format_full_datetime(data.accessed));
                            ui.end_row();

                            ui.label(RichText::new("Solo lectura").strong());
                            ui.label(yes_no(data.readonly));
                            ui.end_row();

                            ui.label(RichText::new("Oculto").strong());
                            ui.label(yes_no(data.hidden));
                            ui.end_row();

                            ui.label(RichText::new("Sistema").strong());
                            ui.label(yes_no(data.system));
                            ui.end_row();
                        });
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let copy_button = ui.button("Copiar ruta");
                    modal_focus.set_first(&copy_button);
                    if copy_button.clicked() {
                        copy_path = true;
                    }
                    if ui.button("Propiedades de Windows…").clicked() {
                        windows_properties = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Cerrar").clicked() {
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
            self.copy_paths_text(vec![properties_path.clone()]);
        }
        if windows_properties && let Err(error) = crate::shell::show_properties(&properties_path) {
            self.set_error(error);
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
            || self.conflict.is_some()
        {
            return;
        }
        let Some(state) = &self.defender_result else {
            return;
        };

        let mut close = false;
        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_defender_result")).show(&self.ctx, |ui| {
                ui.set_width(580.0);
                let mut modal_focus = ModalFocus::default();
                ui.heading("Windows Defender");
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(state.path.display().to_string())
                            .monospace()
                            .size(10.5)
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
                            RichText::new("Análisis completado sin errores.")
                                .strong()
                                .color(ui.visuals().hyperlink_color),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("hexplorer_defender_output")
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
                            RichText::new("El análisis no terminó correctamente.")
                                .strong()
                                .color(ui.visuals().error_fg_color),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("hexplorer_defender_error")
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
                let close_button = ui.button("Cerrar");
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
        if self.conflict.is_some() {
            return;
        }
        let Some(mut state) = self.smb_login.take() else {
            return;
        };

        let mut submit = false;
        let mut cancel = false;
        let edit_background = text_edit_bg(self.dark_mode);

        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_smb_login")).show(&self.ctx, |ui| {
                ui.set_width(470.0);
                let mut modal_focus = ModalFocus::default();
                ui.heading("Conectar a la red");
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "El servidor «{}» ha pedido credenciales.",
                        state.server
                    ))
                    .weak(),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(state.target.display().to_string())
                            .monospace()
                            .size(10.5)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(state.target.display().to_string());
                ui.add_space(8.0);

                ui.label(RichText::new("Usuario").strong());
                let user_response = ui.add(
                    egui::TextEdit::singleline(&mut state.user)
                        .id_salt("hexplorer_smb_user")
                        .desired_width(f32::INFINITY)
                        .hint_text(r"usuario o DOMINIO\usuario")
                        .background_color(edit_background),
                );
                if state.focus {
                    user_response.request_focus();
                    state.focus = false;
                }
                modal_focus.set_first(&user_response);

                ui.add_space(6.0);
                ui.label(RichText::new("Contraseña").strong());
                ui.add(
                    egui::TextEdit::singleline(&mut state.password)
                        .id_salt("hexplorer_smb_password")
                        .desired_width(f32::INFINITY)
                        .password(true)
                        .background_color(edit_background),
                );

                ui.add_space(6.0);
                ui.checkbox(&mut state.remember, "Recordar credenciales en Windows");

                if state.pending {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Conectando con el servidor…").weak());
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
                        .add_enabled(!state.pending, egui::Button::new("Conectar"))
                        .clicked()
                    {
                        submit = true;
                    }
                    if ui
                        .add_enabled(!state.pending, egui::Button::new("Cancelar"))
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
        let Some(mut state) = self.conflict.take() else {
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

        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_conflict")).show(&self.ctx, |ui| {
                ui.set_width(640.0);
                let mut modal_focus = ModalFocus::default();
                ui.heading("Conflicto de nombres");
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "Ya existe un elemento llamado «{source_name}» en el destino."
                    ))
                    .strong(),
                );
                ui.add_space(8.0);

                egui::Grid::new("hexplorer_conflict_grid")
                    .num_columns(3)
                    .spacing([18.0, 5.0])
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label("");
                        ui.label(RichText::new("Origen").strong());
                        ui.label(RichText::new("Destino").strong());
                        ui.end_row();

                        ui.label(RichText::new("Archivo").weak());
                        ui.add(
                            egui::Label::new(RichText::new(&source_name).monospace()).truncate(),
                        )
                        .on_hover_text(state.info.source.display().to_string());
                        ui.add(
                            egui::Label::new(RichText::new(&destination_name).monospace())
                                .truncate(),
                        )
                        .on_hover_text(state.info.destination.display().to_string());
                        ui.end_row();

                        ui.label(RichText::new("Tamaño").weak());
                        ui.label(format_size(state.info.source_size));
                        ui.label(format_size(state.info.destination_size));
                        ui.end_row();

                        ui.label(RichText::new("Modificado").weak());
                        ui.label(format_full_datetime(state.info.source_modified));
                        ui.label(format_full_datetime(state.info.destination_modified));
                        ui.end_row();
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let replace = ui.button(RichText::new("Reemplazar (R)").strong());
                    modal_focus.set_first(&replace);
                    if replace.clicked() {
                        choice = Some(ConflictChoice::Replace);
                    }
                    if ui.button("Omitir (O)").clicked() {
                        choice = Some(ConflictChoice::Skip);
                    }
                    if ui.button("Mantener ambos (M)").clicked() {
                        choice = Some(ConflictChoice::KeepBoth);
                    }
                });

                ui.add_space(8.0);
                ui.checkbox(
                    &mut state.apply_to_all,
                    "Hacer esto para los siguientes conflictos (A)",
                );

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                let cancel_button = ui.button("Cancelar operación (Esc)");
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
            self.conflict = Some(state);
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

        let modal = egui::Modal::new(egui::Id::unique("hexplorer_close_confirmation")).show(
            &self.ctx,
            |ui| {
                ui.set_width(560.0);
                let mut modal_focus = ModalFocus::default();
                ui.heading("Cerrar hexplorer");
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Hay una copia o un movimiento en curso. ¿Qué quieres hacer?")
                        .strong(),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Si cierras y continúas en segundo plano, la operación seguirá \
                             hasta terminar y recibirás una notificación de Windows.",
                    )
                    .weak()
                    .size(10.5),
                );
                ui.add_space(10.0);

                let keep = ui.button(RichText::new("Mantener abierta (Esc)").strong());
                modal_focus.set_first(&keep);
                if keep.clicked() {
                    keep_open = true;
                }
                if ui.button("Cancelar operación y cerrar").clicked() {
                    cancel_and_close = true;
                }
                if ui
                    .button("Cerrar ventana y continuar en segundo plano")
                    .clicked()
                {
                    background = true;
                }

                ui.add_space(4.0);
                ui.label(
                    RichText::new("Tab o flechas para moverte; Enter o Espacio para elegir.")
                        .weak()
                        .size(10.0),
                );
                modal_focus.finish(ui);
            },
        );

        if modal.should_close() {
            keep_open = true;
        }

        if keep_open {
            self.close_confirmation = None;
            return;
        }

        if cancel_and_close {
            self.close_confirmation = None;
            if let Some(operation) = &self.active_operation {
                operation.cancel.store(true, AtomicOrdering::Relaxed);
            }
            if let Some(conflict) = self.conflict.take() {
                let _ = conflict.response.send(ConflictResponse {
                    choice: ConflictChoice::Cancel,
                    apply_to_all: false,
                });
            }
            self.close_when_operation_ends = true;
            if self.active_operation.is_none() {
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }

        if background {
            self.close_confirmation = None;
            if let Some(conflict) = self.conflict.take() {
                let _ = conflict.response.send(ConflictResponse {
                    choice: ConflictChoice::KeepBoth,
                    apply_to_all: true,
                });
            }
            self.close_when_operation_ends = false;
            self.continue_in_background();
        }
    }
}
