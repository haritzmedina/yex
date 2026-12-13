//! Barra superior, pestañas y controles de navegación.

use std::env;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Color32, CursorIcon, Key, Layout, Margin, RichText, Sense, Stroke, TextStyle, Vec2,
};

use crate::app::{HexplorerApp, open_new_window};
use crate::config::ViewMode;
use crate::network;
use crate::ui::icons::{ToolbarIcon, icon_button, settings_button};
use crate::ui::theme::{chrome_bg, text_edit_bg};

const FILTER_WIDTH: f32 = 230.0;

#[derive(Debug)]
pub(crate) enum ToolbarAction {
    Back,
    Forward,
    Up,
    Reload,
    Navigate(PathBuf),
    OpenSettings,
    ToggleSearch,
    TogglePreview,
}

enum TabMenuAction {
    Duplicate,
    CloseOthers,
    Close,
}

impl HexplorerApp {
    pub(crate) fn show_top_bar(&mut self, ui: &mut egui::Ui) {
        let mut activate_tab: Option<usize> = None;
        let mut close_tab: Option<usize> = None;
        let mut create_tab = false;
        let mut toolbar_action: Option<ToolbarAction> = None;
        let mut tab_menu_action: Option<(TabMenuAction, usize)> = None;
        let mut drag_started_tab: Option<usize> = None;
        let mut dragged_tab: Option<(usize, f32)> = None;
        let mut drag_stopped_tab: Option<usize> = None;
        let mut view_mode = self.config.view_mode;
        let dark_mode = self.dark_mode;
        let chrome = chrome_bg(dark_mode);
        let preview_visible = self.preview.visible;

        egui::Panel::top("hexplorer_top")
            .frame(
                egui::Frame::NONE
                    .fill(chrome)
                    .inner_margin(Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("hexplorer_tabs")
                    .max_height(34.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (index, tab) in self.tabs.iter().enumerate() {
                                let is_active = index == self.active_tab;
                                let is_secondary = self.split_view && index == self.secondary_tab;
                                let title = tab.title();
                                let tooltip = if is_active {
                                    format!("{} · panel activo", tab.current_dir.display())
                                } else if is_secondary {
                                    format!("{} · panel secundario", tab.current_dir.display())
                                } else {
                                    tab.current_dir.display().to_string()
                                };

                                let (response, close_response) =
                                    tab_chip(ui, &title, is_active, is_secondary, &tooltip);
                                let response = response.interact(egui::Sense::click_and_drag());

                                if response.clicked() {
                                    activate_tab = Some(index);
                                }
                                if response.middle_clicked() {
                                    close_tab = Some(index);
                                }
                                if close_response.clicked() {
                                    close_tab = Some(index);
                                }
                                if response.drag_started() {
                                    drag_started_tab = Some(index);
                                }
                                if response.dragged() {
                                    dragged_tab = Some((index, response.drag_delta().y));
                                }
                                if response.drag_stopped() {
                                    drag_stopped_tab = Some(index);
                                }
                                response.context_menu(|ui| {
                                    if ui.button("Duplicar pestaña").clicked() {
                                        tab_menu_action = Some((TabMenuAction::Duplicate, index));
                                        ui.close();
                                    }
                                    if ui.button("Cerrar otras pestañas").clicked() {
                                        tab_menu_action = Some((TabMenuAction::CloseOthers, index));
                                        ui.close();
                                    }
                                    if ui.button("Cerrar esta pestaña").clicked() {
                                        tab_menu_action = Some((TabMenuAction::Close, index));
                                        ui.close();
                                    }
                                });

                                if index + 1 < self.tabs.len() {
                                    ui.add_space(2.0);
                                }
                            }

                            let new_response = ui
                                .add(
                                    egui::Button::new("+")
                                        .frame(false)
                                        .min_size(Vec2::new(24.0, 24.0)),
                                )
                                .on_hover_text("Nueva pestaña (Ctrl+T)");
                            if new_response.clicked() {
                                create_tab = true;
                            }
                        });
                    });

                ui.add_space(2.0);

                ui.horizontal(|ui| {
                    let tab = &mut self.tabs[self.active_tab];

                    let can_back = tab.history_index > 0;
                    let can_forward = tab.history_index + 1 < tab.history.len();
                    let can_up = network::parent_path(&tab.current_dir).is_some();

                    if icon_button(
                        ui,
                        ToolbarIcon::Back,
                        "Atrás (Alt+Izquierda)",
                        "Atrás",
                        can_back,
                        false,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::Back);
                    }
                    if icon_button(
                        ui,
                        ToolbarIcon::Forward,
                        "Adelante (Alt+Derecha)",
                        "Adelante",
                        can_forward,
                        false,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::Forward);
                    }
                    if icon_button(
                        ui,
                        ToolbarIcon::Up,
                        "Subir un nivel (Alt+Arriba)",
                        "Subir",
                        can_up,
                        false,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::Up);
                    }
                    if icon_button(
                        ui,
                        ToolbarIcon::Reload,
                        "Recargar (F5)",
                        "Recargar",
                        true,
                        false,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::Reload);
                    }

                    let reserved = FILTER_WIDTH + 270.0;
                    let path_width = (ui.available_width() - reserved).max(120.0);
                    if tab.path_edit_mode {
                        let path_response = ui.add_sized(
                            Vec2::new(path_width, 24.0),
                            egui::TextEdit::singleline(&mut tab.path_input)
                                .font(TextStyle::Monospace)
                                .hint_text("Ruta")
                                .background_color(text_edit_bg(dark_mode)),
                        );
                        if tab.focus_path_input {
                            path_response.request_focus();
                            tab.focus_path_input = false;
                            if tab.path_select_all {
                                select_all_text(ui, &path_response, &tab.path_input);
                                tab.path_select_all = false;
                            }
                        }

                        let enter_pressed = ui.input(|input| input.key_pressed(Key::Enter));
                        let escape_pressed = ui.input(|input| input.key_pressed(Key::Escape));
                        let submitted = enter_pressed
                            && (path_response.has_focus() || path_response.lost_focus());
                        if submitted {
                            if let Some(path) =
                                resolve_input_path(&tab.path_input, &tab.current_dir)
                            {
                                toolbar_action = Some(ToolbarAction::Navigate(path));
                            }
                            tab.path_edit_mode = false;
                            tab.path_input = tab.current_dir.display().to_string();
                        } else if escape_pressed && path_response.has_focus() {
                            tab.path_edit_mode = false;
                            tab.path_input = tab.current_dir.display().to_string();
                            path_response.surrender_focus();
                        } else if path_response.lost_focus() {
                            tab.path_edit_mode = false;
                            tab.path_input = tab.current_dir.display().to_string();
                        }
                    } else {
                        let (rect, background_response) =
                            ui.allocate_exact_size(Vec2::new(path_width, 24.0), Sense::click());
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(4),
                            text_edit_bg(dark_mode),
                        );

                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect.shrink2(Vec2::new(6.0, 2.0)))
                                .layout(Layout::left_to_right(Align::Center)),
                        );
                        child.set_clip_rect(rect);
                        child.spacing_mut().item_spacing.x = 2.0;
                        for (index, (label, path)) in
                            breadcrumb_segments(&tab.current_dir).iter().enumerate()
                        {
                            if index > 0 {
                                child.label(RichText::new(">").weak().size(11.0));
                            }
                            let response = child.add(
                                egui::Button::new(RichText::new(label).size(12.5))
                                    .frame(false)
                                    .min_size(Vec2::new(0.0, 20.0)),
                            );
                            if response.clicked() {
                                toolbar_action = Some(ToolbarAction::Navigate(path.clone()));
                            }
                            response.on_hover_text(path.display().to_string());
                        }

                        if background_response.clicked() {
                            tab.path_edit_mode = true;
                            tab.path_input = tab.current_dir.display().to_string();
                            tab.path_select_all = true;
                            tab.focus_path_input = true;
                        }
                        background_response.on_hover_cursor(CursorIcon::Text);
                    }

                    let search_active = tab.search.active;
                    if icon_button(
                        ui,
                        ToolbarIcon::Recursive,
                        "Buscar también en todas las subcarpetas (Ctrl+Shift+F)",
                        "Recursivo",
                        true,
                        search_active,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::ToggleSearch);
                    }

                    if icon_button(
                        ui,
                        ToolbarIcon::Preview,
                        "Mostrar u ocultar la vista previa (Alt+P)",
                        "Vista previa",
                        true,
                        preview_visible,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::TogglePreview);
                    }

                    let view_response = icon_button(
                        ui,
                        ToolbarIcon::ViewMode,
                        &format!("Modo de vista: {}", view_mode.label()),
                        "Modo de vista",
                        true,
                        false,
                    );
                    egui::Popup::menu(&view_response).show(|ui| {
                        for mode in ViewMode::ALL {
                            if ui
                                .selectable_label(view_mode == mode, mode.label())
                                .clicked()
                            {
                                view_mode = mode;
                                ui.close();
                            }
                        }
                    });

                    if settings_button(ui).on_hover_text("Ajustes").clicked() {
                        toolbar_action = Some(ToolbarAction::OpenSettings);
                    }

                    let filter_response = ui.add_sized(
                        Vec2::new(FILTER_WIDTH, 24.0),
                        egui::TextEdit::singleline(&mut tab.filter)
                            .id_salt(("hexplorer_filter", tab.id))
                            .hint_text(if search_active {
                                "Buscar (* y ?) en subcarpetas…"
                            } else {
                                "Filtrar (* y ?) en esta carpeta…"
                            })
                            .background_color(text_edit_bg(dark_mode)),
                    );
                    if tab.filter_focus_input {
                        filter_response.request_focus();
                        tab.filter_focus_input = false;
                        if tab.filter_select_all {
                            select_all_text(ui, &filter_response, &tab.filter);
                            tab.filter_select_all = false;
                        }
                    }
                    if filter_response.changed() {
                        tab.apply_filter();
                    }
                    let escape_pressed = ui.input(|input| input.key_pressed(Key::Escape));
                    if filter_response.has_focus() && escape_pressed {
                        filter_response.surrender_focus();
                    }
                });
            });

        if let Some(index) = close_tab {
            self.close_tab(index);
        }
        if let Some((action, index)) = tab_menu_action
            && index < self.tabs.len()
        {
            match action {
                TabMenuAction::Duplicate => {
                    let path = self.tabs[index].current_dir.clone();
                    self.open_new_tab(path);
                }
                TabMenuAction::CloseOthers => self.close_other_tabs(index),
                TabMenuAction::Close => self.close_tab(index),
            }
        }
        if let Some(index) = drag_started_tab {
            self.dragging_tab = Some(index);
            self.tab_drag_delta = 0.0;
        }
        if let Some((index, delta)) = dragged_tab
            && self.dragging_tab == Some(index)
        {
            self.tab_drag_delta += delta;
        }
        if let Some(index) = drag_stopped_tab {
            let delta = self.tab_drag_delta;
            self.dragging_tab = None;
            self.tab_drag_delta = 0.0;
            if delta.abs() > 40.0 && index < self.tabs.len() {
                let path = self.tabs[index].current_dir.clone();
                if let Err(error) = open_new_window(&path) {
                    self.set_error(error);
                } else if self.tabs.len() > 1 {
                    self.close_tab(index);
                }
            }
        }
        if let Some(index) = activate_tab
            && index < self.tabs.len()
        {
            if self.split_view && index == self.secondary_tab {
                std::mem::swap(&mut self.active_tab, &mut self.secondary_tab);
            } else {
                self.active_tab = index;
            }
        }
        if create_tab {
            self.new_tab();
        }
        if view_mode != self.config.view_mode {
            self.config.view_mode = view_mode;
            self.config.save_async();
        }
        if let Some(action) = toolbar_action {
            self.apply_toolbar_action(action);
        }
    }
}

fn tab_chip(
    ui: &mut egui::Ui,
    title: &str,
    active: bool,
    secondary: bool,
    tooltip: &str,
) -> (egui::Response, egui::Response) {
    let dark_mode = ui.visuals().dark_mode;
    let (fill, border, text_color) = if active {
        if dark_mode {
            (
                Color32::from_rgb(46, 50, 58),
                Color32::from_rgb(78, 84, 94),
                Color32::from_rgb(235, 238, 243),
            )
        } else {
            (
                Color32::from_rgb(255, 255, 255),
                Color32::from_rgb(180, 186, 196),
                Color32::from_rgb(28, 32, 38),
            )
        }
    } else if secondary {
        (
            if dark_mode {
                Color32::from_rgb(38, 42, 49)
            } else {
                Color32::from_rgb(242, 244, 248)
            },
            ui.visuals().hyperlink_color,
            if dark_mode {
                Color32::from_rgb(215, 220, 228)
            } else {
                Color32::from_rgb(46, 54, 66)
            },
        )
    } else {
        (
            if dark_mode {
                Color32::from_rgb(33, 36, 42)
            } else {
                Color32::from_rgb(236, 238, 242)
            },
            if dark_mode {
                Color32::from_rgb(52, 56, 64)
            } else {
                Color32::from_rgb(207, 211, 219)
            },
            if dark_mode {
                Color32::from_rgb(172, 178, 188)
            } else {
                Color32::from_rgb(86, 93, 104)
            },
        )
    };

    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius {
            nw: 7,
            ne: 7,
            sw: 0,
            se: 0,
        })
        .inner_margin(Margin {
            left: 9,
            right: 3,
            top: 3,
            bottom: 3,
        });

    let inner = frame
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                let mut text = RichText::new(title).size(13.0).color(text_color);
                if active {
                    text = text.strong();
                }
                let title_response = ui.add(
                    egui::Button::new(text)
                        .frame(false)
                        .min_size(Vec2::new(0.0, 22.0)),
                );
                let close_response = ui.add(
                    egui::Button::new(RichText::new("×").size(12.0).color(text_color))
                        .frame(false)
                        .small()
                        .min_size(Vec2::new(18.0, 18.0)),
                );
                (title_response, close_response)
            })
            .inner
        })
        .inner;

    (
        inner.0.on_hover_text(tooltip),
        inner.1.on_hover_text("Cerrar pestaña (Ctrl+W)"),
    )
}

fn breadcrumb_segments(path: &Path) -> Vec<(String, PathBuf)> {
    use std::path::Component;

    if let Some(parts) = network::unc_parts(path) {
        let mut segments: Vec<(String, PathBuf)> = Vec::with_capacity(parts.len());
        let mut current = String::new();
        for (index, part) in parts.iter().enumerate() {
            if index == 0 {
                current = format!(r"\\{part}");
                segments.push((current.clone(), PathBuf::from(&current)));
            } else {
                current.push('\\');
                current.push_str(part);
                segments.push((part.clone(), PathBuf::from(&current)));
            }
        }
        return segments;
    }

    let mut segments: Vec<(String, PathBuf)> = Vec::new();
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
                segments.push((
                    prefix.as_os_str().to_string_lossy().into_owned(),
                    current.clone(),
                ));
            }
            Component::RootDir => {
                current.push(component.as_os_str());
                if let Some(last) = segments.last_mut() {
                    last.1 = current.clone();
                } else {
                    segments.push(("\\".to_owned(), current.clone()));
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                current.push(component.as_os_str());
                if let Some(last) = segments.last_mut() {
                    last.1 = current.clone();
                } else {
                    segments.push(("..".to_owned(), current.clone()));
                }
            }
            Component::Normal(name) => {
                current.push(name);
                segments.push((name.to_string_lossy().into_owned(), current.clone()));
            }
        }
    }

    segments
}

fn select_all_text(ui: &egui::Ui, response: &egui::Response, text: &str) {
    let mut state = egui::text_edit::TextEditState::load(ui.ctx(), response.id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(text.chars().count()),
        )));
    state.store(ui.ctx(), response.id);
}

fn resolve_input_path(input: &str, current_dir: &Path) -> Option<PathBuf> {
    let trimmed = input.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }

    let expanded = expand_environment_variables(trimmed);
    let normalized = network::normalize_path_input(&expanded);
    if normalized.is_empty() {
        return None;
    }

    let path = PathBuf::from(&normalized);
    if network::is_unc_path(&path) {
        return Some(path);
    }

    Some(if path.is_absolute() {
        path
    } else {
        current_dir.join(path)
    })
}

fn expand_environment_variables(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(start) = rest.find('%') {
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('%') {
            let name = &after_start[..end];
            if !name.is_empty()
                && let Some(value) = env::var_os(name)
            {
                output.push_str(&rest[..start]);
                output.push_str(&value.to_string_lossy());
                rest = &after_start[end + 1..];
                continue;
            }
        }

        output.push_str(&rest[..=start]);
        rest = after_start;
    }

    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breadcrumbs_include_drive_and_each_folder() {
        let segments = breadcrumb_segments(Path::new(r"C:\Users\Demo"));
        let labels: Vec<&str> = segments.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["C:", "Users", "Demo"]);
        assert_eq!(segments[0].1, PathBuf::from(r"C:\"));
        assert_eq!(segments[1].1, PathBuf::from(r"C:\Users"));
        assert_eq!(segments[2].1, PathBuf::from(r"C:\Users\Demo"));
    }

    #[test]
    fn breadcrumbs_split_the_unc_server_and_share() {
        let segments = breadcrumb_segments(Path::new(r"\\servidor\recurso\carpeta"));
        let labels: Vec<&str> = segments.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, [r"\\servidor", "recurso", "carpeta"]);
        assert_eq!(segments[0].1, PathBuf::from(r"\\servidor"));
        assert_eq!(segments[1].1, PathBuf::from(r"\\servidor\recurso"));
        assert_eq!(segments[2].1, PathBuf::from(r"\\servidor\recurso\carpeta"));
    }

    #[test]
    fn address_input_normalizes_smb_urls_and_unc() {
        assert_eq!(
            resolve_input_path("smb://servidor/recurso", Path::new(r"C:\Users")),
            Some(PathBuf::from(r"\\servidor\recurso"))
        );
        assert_eq!(
            resolve_input_path(r"\\servidor", Path::new(r"C:\Users")),
            Some(PathBuf::from(r"\\servidor"))
        );
        assert_eq!(
            resolve_input_path("notas", Path::new(r"C:\Users")),
            Some(PathBuf::from(r"C:\Users\notas"))
        );
    }
}
