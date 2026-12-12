//! Barra lateral de accesos rápidos, fijados y unidades.

use std::path::PathBuf;

use eframe::egui::{self, Align, Align2, FontId, Layout, Margin, RichText, Sense, Vec2};

use crate::app::HexplorerApp;
use crate::config::Config;
use crate::ui::icons::{LinkIcon, paint_link_icon};
use crate::ui::theme::chrome_bg;
use crate::util::{same_path, user_home};

const SIDEBAR_WIDTH: f32 = 224.0;

#[derive(Clone, Debug)]
pub(crate) struct QuickLink {
    pub(crate) icon: LinkIcon,
    pub(crate) label: String,
    pub(crate) path: PathBuf,
}

pub(crate) fn default_quick_links() -> Vec<QuickLink> {
    let mut links = Vec::new();

    if let Some(home) = dirs::home_dir().or_else(user_home) {
        push_quick_link(&mut links, LinkIcon::Home, "Inicio", home);
    }
    if let Some(path) = dirs::desktop_dir() {
        push_quick_link(&mut links, LinkIcon::Desktop, "Escritorio", path);
    }
    if let Some(path) = dirs::download_dir() {
        push_quick_link(&mut links, LinkIcon::Downloads, "Descargas", path);
    }
    if let Some(path) = dirs::document_dir() {
        push_quick_link(&mut links, LinkIcon::Documents, "Documentos", path);
    }
    if let Some(path) = dirs::picture_dir() {
        push_quick_link(&mut links, LinkIcon::Pictures, "Imágenes", path);
    }
    if let Some(path) = dirs::audio_dir() {
        push_quick_link(&mut links, LinkIcon::Music, "Música", path);
    }
    if let Some(path) = dirs::video_dir() {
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

impl HexplorerApp {
    pub(crate) fn show_sidebar(&mut self, ui: &mut egui::Ui) {
        let mut navigate_to: Option<PathBuf> = None;
        let mut refresh_drives = false;
        let current_dir = self.active().current_dir.clone();
        let dark_mode = self.dark_mode;
        let chrome = chrome_bg(dark_mode);

        egui::Panel::left("hexplorer_sidebar")
            .default_size(SIDEBAR_WIDTH)
            .min_size(170.0)
            .max_size(360.0)
            .resizable(true)
            .frame(
                egui::Frame::NONE
                    .fill(chrome)
                    .inner_margin(Margin::symmetric(8, 8)),
            )
            .show(ui, |ui| {
                ui.label(RichText::new("ACCESOS RÁPIDOS").size(11.0).weak());
                ui.add_space(4.0);

                for link in &self.quick_links {
                    if sidebar_row(
                        ui,
                        link.icon,
                        &link.label,
                        same_path(&link.path, &current_dir),
                    )
                    .clicked()
                    {
                        navigate_to = Some(link.path.clone());
                    }
                }

                if !self.favorites.is_empty() {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(RichText::new("FIJADOS").size(10.0).weak());
                    ui.add_space(3.0);
                    for link in &self.favorites {
                        if sidebar_row(
                            ui,
                            link.icon,
                            &link.label,
                            same_path(&link.path, &current_dir),
                        )
                        .clicked()
                        {
                            navigate_to = Some(link.path.clone());
                        }
                    }
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label(RichText::new("UNIDADES").size(11.0).weak());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Actualizar").size(11.0))
                                    .frame(false)
                                    .small(),
                            )
                            .on_hover_text("Actualizar unidades")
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
                        ui.label(RichText::new("Buscando unidades…").weak());
                    });
                } else {
                    for drive in &self.drives {
                        let label = drive.display_name();
                        if sidebar_row(
                            ui,
                            LinkIcon::Drive,
                            &label,
                            same_path(&drive.path, &current_dir),
                        )
                        .clicked()
                        {
                            navigate_to = Some(drive.path.clone());
                        }
                    }
                }

                ui.add_space(8.0);
            });

        if refresh_drives {
            self.request_drives();
        }
        if let Some(path) = navigate_to {
            self.navigate_active(path);
        }
    }
}
