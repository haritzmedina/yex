//! Barra lateral de accesos rápidos, fijados y unidades.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Align, Align2, FontId, Layout, Margin, RichText, Sense, Vec2};

use crate::app::YexApp;
use crate::config::{Config, QuickAccessItem};
use crate::i18n::Lang;
use crate::native_dnd::{self, DropTargetKind, ResolvedDropEffect};
use crate::network;
use crate::state::tab::{ContextAction, TabLocation};
use crate::ui::icons::{LinkIcon, paint_link_icon};
use crate::ui::theme::{
    drive_bar_fill, drive_bar_track_fill, secondary_text_color, surface_base,
};
use crate::ui::views::{
    FolderMenuOptions, folder_context_menu, paint_drop_target, pinned_key, register_drop_zone,
};
use crate::util::{format_size, same_path, user_home};

const SIDEBAR_WIDTH: f32 = 224.0;

#[derive(Clone, Debug)]
pub(crate) struct QuickLink {
    pub(crate) icon: LinkIcon,
    pub(crate) label: String,
    pub(crate) path: PathBuf,
}

pub(crate) fn default_quick_links() -> Vec<QuickLink> {
    let mut links = Vec::new();

    if let Some(home) = crate::shell::known_home_dir().or_else(user_home) {
        push_quick_link(&mut links, LinkIcon::Home, "Inicio", home);
    }
    if let Some(path) = crate::shell::known_desktop_dir() {
        push_quick_link(&mut links, LinkIcon::Desktop, "Escritorio", path);
    }
    if let Some(path) = crate::shell::known_downloads_dir() {
        push_quick_link(&mut links, LinkIcon::Downloads, "Descargas", path);
    }
    if let Some(path) = crate::shell::known_documents_dir() {
        push_quick_link(&mut links, LinkIcon::Documents, "Documentos", path);
    }
    if let Some(path) = crate::shell::known_pictures_dir() {
        push_quick_link(&mut links, LinkIcon::Pictures, "Imágenes", path);
    }
    if let Some(path) = crate::shell::known_music_dir() {
        push_quick_link(&mut links, LinkIcon::Music, "Música", path);
    }
    if let Some(path) = crate::shell::known_videos_dir() {
        push_quick_link(&mut links, LinkIcon::Videos, "Vídeos", path);
    }

    links
}

fn push_quick_link(links: &mut Vec<QuickLink>, icon: LinkIcon, label: &str, path: PathBuf) {
    if path.as_os_str().is_empty() || links.iter().any(|link| same_path(&link.path, &path)) {
        return;
    }

    links.push(QuickLink {
        icon,
        label: label.to_owned(),
        path,
    });
}

pub(crate) fn favorites_from_config(config: &Config) -> Vec<QuickLink> {
    config
        .favorites
        .iter()
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| {
            let label = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| path.display().to_string());

            QuickLink {
                icon: LinkIcon::Favorite,
                label,
                path: path.clone(),
            }
        })
        .collect()
}

fn sidebar_row(ui: &mut egui::Ui, icon: LinkIcon, label: &str, selected: bool) -> egui::Response {
    let height = 26.0;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());

    if ui.is_rect_visible(rect) {
        let selected_fill = ui.visuals().selection.bg_fill;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let normal_text = ui.visuals().text_color();
        let selected_text = ui.visuals().selection.stroke.color;

        if selected {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(6), selected_fill);
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(6), hover_fill);
        }

        let color = if selected { selected_text } else { normal_text };
        let painter = ui.painter().with_clip_rect(rect);
        let icon_rect = egui::Rect::from_center_size(
            rect.left_center() + Vec2::new(18.0, 0.0),
            Vec2::splat(15.0),
        );
        paint_link_icon(icon, &painter, icon_rect, color);
        painter.text(
            rect.left_center() + Vec2::new(34.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            color,
        );
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));

    response
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DriveBarState {
    Hidden,
    Normal(f32),
    Critical(f32),
}

/// Calcula el estado visual de la barra de almacenamiento de una unidad.
///
/// Usa aritmética entera exacta (`used * 10 >= total * 9`) para el umbral
/// crítico (>= 90 % ocupado / <= 10 % libre) evitando errores de redondeo
/// en coma flotante y divisiones por cero cuando `total_bytes == 0`.
pub(crate) fn drive_bar_state(total_bytes: u64, available_bytes: u64) -> DriveBarState {
    if total_bytes == 0 {
        return DriveBarState::Hidden;
    }
    let used = total_bytes.saturating_sub(available_bytes);
    let critical = u128::from(used) * 10 >= u128::from(total_bytes) * 9;
    let fraction = (used as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32;
    if critical {
        DriveBarState::Critical(fraction)
    } else {
        DriveBarState::Normal(fraction)
    }
}

fn sidebar_drive_row(
    ui: &mut egui::Ui,
    label: &str,
    usage: Option<&str>,
    bar_state: DriveBarState,
    selected: bool,
    remote: bool,
) -> egui::Response {
    let height = if usage.is_some() { 46.0 } else { 26.0 };
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());

    if ui.is_rect_visible(rect) {
        let dark_mode = ui.visuals().dark_mode;
        let selected_fill = ui.visuals().selection.bg_fill;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let normal_text = ui.visuals().text_color();
        let selected_text = ui.visuals().selection.stroke.color;
        let sub_text = secondary_text_color(dark_mode);

        if selected {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(6), selected_fill);
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(6), hover_fill);
        }

        let color = if selected { selected_text } else { normal_text };
        let painter = ui.painter().with_clip_rect(rect);
        let icon_rect = egui::Rect::from_center_size(
            egui::Pos2::new(rect.left() + 18.0, rect.top() + 15.0),
            Vec2::splat(15.0),
        );
        let icon_color = if remote && !selected {
            ui.visuals().hyperlink_color
        } else {
            color
        };
        paint_link_icon(
            if remote {
                LinkIcon::Network
            } else {
                LinkIcon::Drive
            },
            &painter,
            icon_rect,
            icon_color,
        );
        painter.text(
            egui::Pos2::new(rect.left() + 34.0, rect.top() + 13.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            color,
        );

        if let Some(usage) = usage {
            painter.text(
                egui::Pos2::new(rect.left() + 34.0, rect.top() + 29.0),
                Align2::LEFT_CENTER,
                usage,
                FontId::proportional(11.5),
                if selected { color } else { sub_text },
            );

            if let Some((fraction, critical)) = match bar_state {
                DriveBarState::Hidden => None,
                DriveBarState::Normal(fraction) => Some((fraction, false)),
                DriveBarState::Critical(fraction) => Some((fraction, true)),
            } {
                let track = egui::Rect::from_min_size(
                    egui::Pos2::new(rect.left() + 34.0, rect.bottom() - 5.0),
                    Vec2::new((rect.width() - 44.0).max(20.0), 3.0),
                );
                painter.rect_filled(
                    track,
                    egui::CornerRadius::same(2),
                    drive_bar_track_fill(dark_mode),
                );
                let used = track.width() * fraction.clamp(0.0, 1.0);
                painter.rect_filled(
                    egui::Rect::from_min_size(track.min, Vec2::new(used, track.height())),
                    egui::CornerRadius::same(2),
                    drive_bar_fill(dark_mode, critical),
                );
            }
        }
    }

    response.widget_info(|| {
        let label = match usage {
            Some(usage) => format!("{label}. {usage}"),
            None => label.to_owned(),
        };
        egui::WidgetInfo::labeled(egui::Role::Button, true, label)
    });

    response
}

pub(crate) fn quick_access_item_for_icon(icon: LinkIcon) -> Option<QuickAccessItem> {
    match icon {
        LinkIcon::Home => Some(QuickAccessItem::Home),
        LinkIcon::Desktop => Some(QuickAccessItem::Desktop),
        LinkIcon::Downloads => Some(QuickAccessItem::Downloads),
        LinkIcon::Documents => Some(QuickAccessItem::Documents),
        LinkIcon::Pictures => Some(QuickAccessItem::Pictures),
        LinkIcon::Music => Some(QuickAccessItem::Music),
        LinkIcon::Videos => Some(QuickAccessItem::Videos),
        LinkIcon::Trash => Some(QuickAccessItem::RecycleBin),
        _ => None,
    }
}

pub(crate) fn quick_link_label(link: &QuickLink, lang: Lang) -> &str {
    let s = lang.strings();
    match link.icon {
        LinkIcon::Home => s.sidebar_home,
        LinkIcon::Desktop => s.sidebar_desktop,
        LinkIcon::Downloads => s.sidebar_downloads,
        LinkIcon::Documents => s.sidebar_documents,
        LinkIcon::Pictures => s.sidebar_pictures,
        LinkIcon::Music => s.sidebar_music,
        LinkIcon::Videos => s.sidebar_videos,
        _ => &link.label,
    }
}

fn register_sidebar_folder_target(
    state: &Arc<Mutex<native_dnd::DropTargetState>>,
    hover: &native_dnd::DragHoverSnapshot,
    painter: &egui::Painter,
    rect: egui::Rect,
    path: &Path,
) {
    register_drop_zone(
        state,
        rect,
        DropTargetKind::SidebarFolder(path.to_path_buf()),
    );
    if hover.effect != ResolvedDropEffect::None
        && matches!(
            &hover.hovered_kind,
            Some(DropTargetKind::SidebarFolder(hovered)) if hovered.as_path() == path
        )
    {
        paint_drop_target(painter, rect);
    }
}

impl YexApp {
    pub(crate) fn show_sidebar(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let s = lang.strings();
        let mut navigate_to: Option<PathBuf> = None;
        let mut refresh_drives = false;
        let mut sidebar_action: Option<ContextAction> = None;
        let mut open_network_dialog = false;
        let mut open_trash = false;
        let mut open_trash_new_tab = false;
        let mut remove_network_link: Option<PathBuf> = None;
        let network_links = self.config.network_links.clone();
        let active_location = self.active().location.clone();
        let current_dir = active_location.as_path();
        let is_trash_active = active_location.is_recycle_bin();
        let pinned_keys = self.pinned_path_keys();
        let integrations = self.available_integrations.clone();
        let has_clipboard = self.has_file_clipboard();
        let dark_mode = self.dark_mode;
        let drop_target_state = self.drop_target_state.clone();
        let dnd_hover = self.dnd_hover_snapshot.clone();
        let base = surface_base(dark_mode);
        let window_width = ui.available_width();
        // En ventanas muy estrechas (< 540 px lógicos) ocultamos temporalmente la barra
        // lateral para que la lista de archivos mantenga espacio usable sin empujar egui.
        if window_width < 540.0 {
            return;
        }
        let sidebar_min = if window_width < 760.0 { 130.0 } else { 170.0 };
        let sidebar_max = (window_width * 0.35).clamp(sidebar_min, 360.0);
        let sidebar_default = SIDEBAR_WIDTH.clamp(sidebar_min, sidebar_max);

        egui::Panel::left("yex_sidebar")
            .default_size(sidebar_default)
            .min_size(sidebar_min)
            .max_size(sidebar_max)
            .resizable(true)
            .frame(
                egui::Frame::NONE
                    .fill(base)
                    .inner_margin(Margin {
                        left: 8,
                        right: 8,
                        top: 14,
                        bottom: 8,
                    }),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("yex_sidebar_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let visible_quick_links: Vec<&QuickLink> = self
                            .quick_links
                            .iter()
                            .filter(|link| {
                                quick_access_item_for_icon(link.icon)
                                    .is_none_or(|item| self.config.is_quick_access_visible(item))
                            })
                            .collect();
                        let show_trash =
                            self.config.is_quick_access_visible(QuickAccessItem::RecycleBin);
                        let show_quick_access_section =
                            !self.config.all_quick_access_hidden()
                                && (!visible_quick_links.is_empty() || show_trash);

                        if show_quick_access_section {
                            ui.label(RichText::new(s.sidebar_quick_access).size(11.0).weak());
                            ui.add_space(4.0);

                            for link in visible_quick_links {
                                let label = quick_link_label(link, lang);
                                let response = sidebar_row(
                                    ui,
                                    link.icon,
                                    label,
                                    current_dir.is_some_and(|dir| same_path(&link.path, dir)),
                                );
                                register_sidebar_folder_target(
                                    &drop_target_state,
                                    &dnd_hover,
                                    ui.painter(),
                                    response.rect,
                                    &link.path,
                                );
                                if response.clicked() {
                                    navigate_to = Some(link.path.clone());
                                }
                                if response.middle_clicked() {
                                    sidebar_action = Some(ContextAction::OpenNewTab {
                                        path: link.path.clone(),
                                    });
                                }
                                response.context_menu(|ui| {
                                    let menu_options = FolderMenuOptions {
                                        has_clipboard,
                                        pinned: pinned_keys.contains(&pinned_key(&link.path)),
                                        integrations: &integrations,
                                        lang,
                                        show_open: true,
                                        show_pin: true,
                                        show_refresh: false,
                                    };
                                    if let Some(action) =
                                        folder_context_menu(ui, &link.path, &menu_options)
                                    {
                                        sidebar_action = Some(action);
                                        ui.close();
                                    }
                                });
                            }

                            if show_trash {
                                ui.add_space(2.0);
                                let trash_response = sidebar_row(
                                    ui,
                                    LinkIcon::Trash,
                                    s.sidebar_trash,
                                    is_trash_active,
                                );
                                register_drop_zone(
                                    &drop_target_state,
                                    trash_response.rect,
                                    DropTargetKind::SidebarTrash,
                                );
                                if dnd_hover.effect != ResolvedDropEffect::None
                                    && matches!(
                                        &dnd_hover.hovered_kind,
                                        Some(DropTargetKind::SidebarTrash)
                                    )
                                {
                                    paint_drop_target(ui.painter(), trash_response.rect);
                                }
                                if trash_response.clicked() {
                                    open_trash = true;
                                }
                                if trash_response.middle_clicked() {
                                    open_trash_new_tab = true;
                                }
                                trash_response.context_menu(|ui| {
                                    if ui.button(s.open).clicked() {
                                        open_trash = true;
                                        ui.close();
                                    }
                                    if ui.button(s.open_new_tab).clicked() {
                                        open_trash_new_tab = true;
                                        ui.close();
                                    }
                                });
                                trash_response.on_hover_text(s.sidebar_trash_tooltip);
                            }
                        }

                        if !self.favorites.is_empty() {
                            if show_quick_access_section {
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                            }
                            ui.label(RichText::new(s.sidebar_pinned).size(11.5).weak());
                            ui.add_space(3.0);
                            for link in &self.favorites {
                                let response = sidebar_row(
                                    ui,
                                    link.icon,
                                    &link.label,
                                    current_dir.is_some_and(|dir| same_path(&link.path, dir)),
                                );
                                register_sidebar_folder_target(
                                    &drop_target_state,
                                    &dnd_hover,
                                    ui.painter(),
                                    response.rect,
                                    &link.path,
                                );
                                if response.clicked() {
                                    navigate_to = Some(link.path.clone());
                                }
                                if response.middle_clicked() {
                                    sidebar_action = Some(ContextAction::OpenNewTab {
                                        path: link.path.clone(),
                                    });
                                }
                                response.context_menu(|ui| {
                                    let menu_options = FolderMenuOptions {
                                        has_clipboard,
                                        pinned: pinned_keys.contains(&pinned_key(&link.path)),
                                        integrations: &integrations,
                                        lang,
                                        show_open: true,
                                        show_pin: true,
                                        show_refresh: false,
                                    };
                                    if let Some(action) =
                                        folder_context_menu(ui, &link.path, &menu_options)
                                    {
                                        sidebar_action = Some(action);
                                        ui.close();
                                    }
                                });
                            }
                        }

                        ui.add_space(12.0);
                        ui.separator();
                        ui.add_space(8.0);

                        ui.horizontal(|ui| {
                            ui.label(RichText::new(s.sidebar_drives).size(11.0).weak());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new(s.refresh).size(11.0))
                                            .frame(false)
                                            .small(),
                                    )
                                    .on_hover_text(s.sidebar_drives_refresh_tooltip)
                                    .clicked()
                                {
                                    refresh_drives = true;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        if self.drives.is_empty() && self.drives_loading {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new(s.sidebar_drives_loading).weak());
                            });
                        } else {
                            for drive in &self.drives {
                                let label = drive.display_name();
                                let usage = if drive.remote {
                                    if drive.total_space > 0 {
                                        Some(lang.drive_network_free_of(
                                            &format_size(drive.available_space),
                                            &format_size(drive.total_space),
                                        ))
                                    } else {
                                        Some(s.sidebar_network_drive.to_owned())
                                    }
                                } else {
                                    (drive.total_space > 0).then(|| {
                                        lang.drive_free_of(
                                            &format_size(drive.available_space),
                                            &format_size(drive.total_space),
                                        )
                                    })
                                };
                                let usage = if !drive.remote && drive.total_space == 0 {
                                    None
                                } else {
                                    usage
                                };
                                let response = sidebar_drive_row(
                                    ui,
                                    &label,
                                    usage.as_deref(),
                                    drive_bar_state(drive.total_space, drive.available_space),
                                    current_dir.is_some_and(|dir| same_path(&drive.path, dir)),
                                    drive.remote,
                                );
                                register_sidebar_folder_target(
                                    &drop_target_state,
                                    &dnd_hover,
                                    ui.painter(),
                                    response.rect,
                                    &drive.path,
                                );
                                if response.clicked() {
                                    navigate_to = Some(drive.path.clone());
                                }
                                if response.middle_clicked() {
                                    sidebar_action = Some(ContextAction::OpenNewTab {
                                        path: drive.path.clone(),
                                    });
                                }
                                response.context_menu(|ui| {
                                    if ui.button(s.open_new_tab).clicked() {
                                        sidebar_action = Some(ContextAction::OpenNewTab {
                                            path: drive.path.clone(),
                                        });
                                        ui.close();
                                    }
                                    if ui.button(s.properties).clicked() {
                                        sidebar_action =
                                            Some(ContextAction::Properties(vec![drive.path.clone()]));
                                        ui.close();
                                    }
                                });
                            }
                        }

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(8.0);

                        ui.horizontal(|ui| {
                            ui.label(RichText::new(s.sidebar_network).size(11.0).weak());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(s.sidebar_connect).size(11.0),
                                        )
                                        .frame(false)
                                        .small(),
                                    )
                                    .on_hover_text(s.sidebar_connect_tooltip)
                                    .clicked()
                                {
                                    open_network_dialog = true;
                                }
                            });
                        });
                        ui.add_space(4.0);

                        if network_links.is_empty() {
                            ui.label(
                                RichText::new(s.sidebar_no_network_links)
                                    .weak()
                                    .size(11.5),
                            );
                        } else {
                            for path in &network_links {
                                let label = network::network_link_label(path);
                                let response = sidebar_row(
                                    ui,
                                    LinkIcon::Network,
                                    &label,
                                    current_dir.is_some_and(|dir| same_path(path, dir)),
                                )
                                .on_hover_text(path.display().to_string());
                                register_sidebar_folder_target(
                                    &drop_target_state,
                                    &dnd_hover,
                                    ui.painter(),
                                    response.rect,
                                    path,
                                );
                                if response.clicked() {
                                    navigate_to = Some(path.clone());
                                }
                                if response.middle_clicked() {
                                    sidebar_action = Some(ContextAction::OpenNewTab {
                                        path: path.clone(),
                                    });
                                }
                                response.context_menu(|ui| {
                                    if ui.button(s.open).clicked() {
                                        navigate_to = Some(path.clone());
                                        ui.close();
                                    }
                                    if ui.button(s.open_new_tab).clicked() {
                                        sidebar_action =
                                            Some(ContextAction::OpenNewTab { path: path.clone() });
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button(s.sidebar_remove_from_sidebar).clicked() {
                                        remove_network_link = Some(path.clone());
                                        ui.close();
                                    }
                                });
                            }
                        }

                        ui.add_space(8.0);
                    });
            });

        if refresh_drives {
            self.request_drives_refresh(true);
        }
        if open_network_dialog {
            self.open_network_dialog();
        }
        if open_trash {
            self.navigate_active_location(TabLocation::RecycleBin);
        }
        if open_trash_new_tab {
            self.open_new_tab_location(TabLocation::RecycleBin);
        }
        if let Some(path) = remove_network_link {
            self.config
                .network_links
                .retain(|candidate| !same_path(candidate, &path));
            self.config.save_async();
            self.set_notice(s.sidebar_network_removed_notice, false);
        }
        if let Some(path) = navigate_to {
            self.navigate_active(path);
        }
        if let Some(action) = sidebar_action {
            self.apply_context_action(action, self.active_tab);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_and_pinned_paths_on_sleeping_drive_do_not_trigger_disk_io() {
        let config = Config {
            favorites: vec![
                PathBuf::from(r"F:\odrive"),
                PathBuf::from(r"C:\Proyectos\yex"),
            ],
            ..Config::default()
        };
        let favorites = favorites_from_config(&config);
        assert_eq!(favorites.len(), 2);
        assert_eq!(favorites[0].path, PathBuf::from(r"F:\odrive"));
        assert_eq!(favorites[0].label, "odrive");
        assert_eq!(favorites[1].path, PathBuf::from(r"C:\Proyectos\yex"));
    }

    #[test]
    fn drive_bar_state_switches_to_critical_at_ninety_percent_and_handles_zero_total() {
        assert_eq!(drive_bar_state(0, 0), DriveBarState::Hidden);
        assert_eq!(drive_bar_state(0, 100), DriveBarState::Hidden);

        match drive_bar_state(1_000, 1_000) {
            DriveBarState::Normal(fraction) => assert!((fraction - 0.0).abs() < 1e-6),
            other => panic!("0% debe ser Normal, obtenido {other:?}"),
        }

        match drive_bar_state(1_000, 101) {
            DriveBarState::Normal(fraction) => assert!((fraction - 0.899).abs() < 1e-4),
            other => panic!("89.9% debe ser Normal, obtenido {other:?}"),
        }

        match drive_bar_state(1_000, 100) {
            DriveBarState::Critical(fraction) => assert!((fraction - 0.9).abs() < 1e-6),
            other => panic!("90.0% debe ser Critical, obtenido {other:?}"),
        }

        match drive_bar_state(1_000, 50) {
            DriveBarState::Critical(fraction) => assert!((fraction - 0.95).abs() < 1e-6),
            other => panic!("95.0% debe ser Critical, obtenido {other:?}"),
        }

        match drive_bar_state(1_000, 0) {
            DriveBarState::Critical(fraction) => assert!((fraction - 1.0).abs() < 1e-6),
            other => panic!("100.0% debe ser Critical, obtenido {other:?}"),
        }

        // Defensivo si available > total.
        match drive_bar_state(1_000, 1_500) {
            DriveBarState::Normal(fraction) => assert!((fraction - 0.0).abs() < 1e-6),
            other => panic!("available > total debe ser Normal(0.0), obtenido {other:?}"),
        }
    }
}
