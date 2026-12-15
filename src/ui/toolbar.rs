//! Barra superior, pestañas y controles de navegación.

use std::env;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Color32, CursorIcon, Key, Layout, Margin, RichText, Sense, Stroke, TextStyle, Vec2,
};

use crate::app::{YexApp, open_new_window};
use crate::config::ViewMode;
use crate::i18n::Lang;
use crate::network;
use crate::state::tab::TabLocation;
use crate::ui::icons::{
    LinkIcon, PanelIcon, ToolbarIcon, icon_button, paint_breadcrumb_separator, paint_link_icon,
    paint_panel_icon, settings_button,
};
use crate::ui::theme::{border_color, surface_base, surface_raised, text_edit_bg};

const FILTER_WIDTH: f32 = 240.0;
const TAB_HEIGHT: f32 = 28.0;
const TOOLBAR_CONTROL_HEIGHT: f32 = 28.0;
const INPUT_CORNER_RADIUS: u8 = 6;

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

impl YexApp {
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
        let lang = self.lang;
        let s = lang.strings();
        let base = surface_base(dark_mode);
        let raised = surface_raised(dark_mode);
        let border = border_color(dark_mode);
        let preview_visible = self.preview.visible;

        egui::Panel::top("yex_top")
            .frame(egui::Frame::NONE.fill(base).inner_margin(Margin::ZERO))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

                // --- Fila superior: barra de pestañas conectada ---
                let mut active_tab_rect: Option<egui::Rect> = None;
                let tab_strip_response = egui::Frame::NONE
                    .fill(base)
                    .inner_margin(Margin {
                        left: 8,
                        right: 8,
                        top: 6,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        egui::ScrollArea::horizontal()
                            .id_salt("yex_tabs")
                            .max_height(TAB_HEIGHT)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(ui.available_width(), TAB_HEIGHT),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        for (index, tab) in self.tabs.iter().enumerate() {
                                            let is_active = index == self.active_tab;
                                            let is_secondary =
                                                self.split_view && index == self.secondary_tab;
                                            let title = tab.title(lang);
                                            let tooltip = match &tab.location {
                                                TabLocation::Path(path) => {
                                                    if is_active {
                                                        lang.tab_tooltip_active(path)
                                                    } else if is_secondary {
                                                        lang.tab_tooltip_secondary(path)
                                                    } else {
                                                        path.display().to_string()
                                                    }
                                                }
                                                TabLocation::RecycleBin => {
                                                    s.trash_title.to_owned()
                                                }
                                            };

                                            let (tab_rect, response, close_response) = tab_chip(
                                                ui,
                                                &title,
                                                is_active,
                                                is_secondary,
                                                &tooltip,
                                                lang,
                                            );
                                            if is_active {
                                                active_tab_rect = Some(tab_rect);
                                            }
                                            let response =
                                                response.interact(egui::Sense::click_and_drag());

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
                                                if ui.button(s.tab_duplicate).clicked() {
                                                    tab_menu_action =
                                                        Some((TabMenuAction::Duplicate, index));
                                                    ui.close();
                                                }
                                                if ui.button(s.tab_close_others).clicked() {
                                                    tab_menu_action =
                                                        Some((TabMenuAction::CloseOthers, index));
                                                    ui.close();
                                                }
                                                if ui.button(s.tab_close_this).clicked() {
                                                    tab_menu_action =
                                                        Some((TabMenuAction::Close, index));
                                                    ui.close();
                                                }
                                            });
                                        }

                                        ui.add_space(2.0);
                                        if new_tab_button(ui, lang).clicked() {
                                            create_tab = true;
                                        }
                                    },
                                );
                            });
                    });

                // --- Fila inferior: barra de navegación nivelada (28 px) ---
                let nav_response = egui::Frame::NONE
                    .fill(raised)
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(ui.available_width(), TOOLBAR_CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let tab = &mut self.tabs[self.active_tab];

                                let is_recycle_bin = tab.is_recycle_bin();
                                let can_back = tab.can_go_back();
                                let can_forward = tab.can_go_forward();
                                let can_up = tab
                                    .current_dir()
                                    .and_then(network::parent_path)
                                    .is_some();

                                if icon_button(
                                    ui,
                                    ToolbarIcon::Back,
                                    s.toolbar_back_tooltip,
                                    s.toolbar_back,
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
                                    s.toolbar_forward_tooltip,
                                    s.toolbar_forward,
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
                                    s.toolbar_up_tooltip,
                                    s.toolbar_up,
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
                                    s.toolbar_reload_tooltip,
                                    s.toolbar_reload,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    toolbar_action = Some(ToolbarAction::Reload);
                                }

                                // 4 botones a la derecha (28 px c/u) + espacios + caja de filtro
                                let right_reserved = FILTER_WIDTH + 4.0 * 28.0 + 5.0 * 6.0;
                                let path_width = (ui.available_width() - right_reserved).max(140.0);

                                if tab.path_edit_mode {
                                    let path_response = toolbar_text_field(
                                        ui,
                                        path_width,
                                        dark_mode,
                                        border,
                                        |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut tab.path_input)
                                                    .id_salt(("yex_path_input", tab.id))
                                                    .frame(egui::Frame::NONE)
                                                    .font(TextStyle::Monospace)
                                                    .hint_text(s.toolbar_path_hint)
                                                    .desired_width(f32::INFINITY),
                                            )
                                        },
                                    );
                                    if tab.focus_path_input {
                                        path_response.request_focus();
                                        tab.focus_path_input = false;
                                        if tab.path_select_all {
                                            select_all_text(ui, &path_response, &tab.path_input);
                                            tab.path_select_all = false;
                                        }
                                    }

                                    let enter_pressed =
                                        ui.input(|input| input.key_pressed(Key::Enter));
                                    let escape_pressed =
                                        ui.input(|input| input.key_pressed(Key::Escape));
                                    let submitted = enter_pressed
                                        && (path_response.has_focus()
                                            || path_response.lost_focus());
                                    if submitted {
                                        let base_dir = tab
                                            .current_dir()
                                            .map(Path::to_path_buf)
                                            .unwrap_or_else(|| PathBuf::from(r"C:\"));
                                        if let Some(path) =
                                            resolve_input_path(&tab.path_input, &base_dir)
                                        {
                                            toolbar_action = Some(ToolbarAction::Navigate(path));
                                        }
                                        tab.path_edit_mode = false;
                                        tab.path_input = tab.location.display_input();
                                    } else if escape_pressed && path_response.has_focus() {
                                        tab.path_edit_mode = false;
                                        tab.path_input = tab.location.display_input();
                                        path_response.surrender_focus();
                                    } else if path_response.lost_focus() {
                                        tab.path_edit_mode = false;
                                        tab.path_input = tab.location.display_input();
                                    }
                                } else {
                                    let (rect, background_response) = ui.allocate_exact_size(
                                        Vec2::new(path_width, TOOLBAR_CONTROL_HEIGHT),
                                        Sense::click(),
                                    );
                                    ui.painter().rect_filled(
                                        rect,
                                        egui::CornerRadius::same(INPUT_CORNER_RADIUS),
                                        text_edit_bg(dark_mode),
                                    );
                                    ui.painter().rect_stroke(
                                        rect,
                                        egui::CornerRadius::same(INPUT_CORNER_RADIUS),
                                        Stroke::new(1.0, border),
                                        egui::StrokeKind::Inside,
                                    );

                                    let mut child = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(rect.shrink2(Vec2::new(6.0, 3.0)))
                                            .layout(Layout::left_to_right(Align::Center)),
                                    );
                                    child.set_clip_rect(rect.shrink(1.0));
                                    child.spacing_mut().item_spacing.x = 1.0;
                                    let mut segment_clicked = false;
                                    match &tab.location {
                                        TabLocation::Path(current_dir) => {
                                            for (index, (label, path)) in
                                                breadcrumb_segments(current_dir).iter().enumerate()
                                            {
                                                if index > 0 {
                                                    let (separator_rect, _) = child
                                                        .allocate_exact_size(
                                                            Vec2::new(10.0, 22.0),
                                                            Sense::hover(),
                                                        );
                                                    paint_breadcrumb_separator(
                                                        child.painter(),
                                                        separator_rect.shrink(1.0),
                                                        child.visuals().weak_text_color(),
                                                    );
                                                }
                                                let response = breadcrumb_pill(&mut child, label);
                                                if response.clicked() {
                                                    segment_clicked = true;
                                                    toolbar_action = Some(ToolbarAction::Navigate(
                                                        path.clone(),
                                                    ));
                                                }
                                                response.on_hover_text(path.display().to_string());
                                            }
                                        }
                                        TabLocation::RecycleBin => {
                                            let response =
                                                trash_breadcrumb_pill(&mut child, s.trash_title);
                                            if response.clicked() {
                                                segment_clicked = true;
                                                toolbar_action = Some(ToolbarAction::Reload);
                                            }
                                            response.on_hover_text(s.trash_subtitle);
                                        }
                                    }

                                    if background_response.clicked() && !segment_clicked {
                                        tab.path_edit_mode = true;
                                        tab.path_input = tab.location.display_input();
                                        tab.path_select_all = true;
                                        tab.focus_path_input = true;
                                    }
                                    background_response.on_hover_cursor(CursorIcon::Text);
                                }

                                let search_active = tab.search.active;
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if settings_button(ui, s.toolbar_settings)
                                        .on_hover_text(s.toolbar_settings)
                                        .clicked()
                                    {
                                        toolbar_action = Some(ToolbarAction::OpenSettings);
                                    }

                                    let view_tooltip = lang.view_mode_tooltip(view_mode);
                                    let view_response = icon_button(
                                        ui,
                                        ToolbarIcon::ViewMode,
                                        &view_tooltip,
                                        s.toolbar_view_mode,
                                        !is_recycle_bin,
                                        false,
                                    );
                                    if !is_recycle_bin {
                                        egui::Popup::menu(&view_response).show(|ui| {
                                            for mode in ViewMode::ALL {
                                                if ui
                                                    .selectable_label(
                                                        view_mode == mode,
                                                        lang.view_mode_label(mode),
                                                    )
                                                    .clicked()
                                                {
                                                    view_mode = mode;
                                                    ui.close();
                                                }
                                            }
                                        });
                                    }

                                    if icon_button(
                                        ui,
                                        ToolbarIcon::Preview,
                                        s.toolbar_preview_tooltip,
                                        s.toolbar_preview,
                                        !is_recycle_bin,
                                        preview_visible && !is_recycle_bin,
                                    )
                                    .clicked()
                                    {
                                        toolbar_action = Some(ToolbarAction::TogglePreview);
                                    }

                                    if icon_button(
                                        ui,
                                        ToolbarIcon::Recursive,
                                        s.toolbar_recursive_tooltip,
                                        s.toolbar_recursive,
                                        !is_recycle_bin,
                                        search_active && !is_recycle_bin,
                                    )
                                    .clicked()
                                    {
                                        toolbar_action = Some(ToolbarAction::ToggleSearch);
                                    }

                                    let filter_response = toolbar_text_field(
                                        ui,
                                        FILTER_WIDTH,
                                        dark_mode,
                                        border,
                                        |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut tab.filter)
                                                    .id_salt(("yex_filter", tab.id))
                                                    .frame(egui::Frame::NONE)
                                                    .font(egui::FontId::proportional(13.0))
                                                    .hint_text(if search_active {
                                                        s.toolbar_search_hint
                                                    } else {
                                                        s.toolbar_filter_hint
                                                    })
                                                    .desired_width(f32::INFINITY),
                                            )
                                        },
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
                                    let escape_pressed =
                                        ui.input(|input| input.key_pressed(Key::Escape));
                                    if filter_response.has_focus() && escape_pressed {
                                        filter_response.surrender_focus();
                                    }
                                });
                            },
                        );
                    });

                // Dibuja el separador de 1 px entre la barra de pestañas y la barra de navegación,
                // interrumpido bajo la pestaña activa para fusionarla con la barra inferior.
                let painter = ui.painter();
                let strip_rect = tab_strip_response.response.rect;
                let seam_y = strip_rect.bottom() - 0.5;
                let seam_stroke = Stroke::new(1.0, border);
                if let Some(active_rect) = active_tab_rect {
                    if active_rect.left() > strip_rect.left() {
                        painter.line_segment(
                            [
                                egui::pos2(strip_rect.left(), seam_y),
                                egui::pos2(active_rect.left() + 0.5, seam_y),
                            ],
                            seam_stroke,
                        );
                    }
                    if active_rect.right() < strip_rect.right() {
                        painter.line_segment(
                            [
                                egui::pos2(active_rect.right() - 0.5, seam_y),
                                egui::pos2(strip_rect.right(), seam_y),
                            ],
                            seam_stroke,
                        );
                    }
                    // Sella cualquier costura entre la base de la pestaña activa y la barra de navegación.
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(active_rect.left() + 1.0, strip_rect.bottom() - 1.5),
                            egui::pos2(active_rect.right() - 1.0, strip_rect.bottom() + 1.5),
                        ),
                        egui::CornerRadius::ZERO,
                        raised,
                    );
                } else {
                    painter.line_segment(
                        [
                            egui::pos2(strip_rect.left(), seam_y),
                            egui::pos2(strip_rect.right(), seam_y),
                        ],
                        seam_stroke,
                    );
                }

                // Borde inferior limpio de 1 px bajo la barra de navegación.
                let nav_rect = nav_response.response.rect;
                painter.line_segment(
                    [
                        egui::pos2(nav_rect.left(), nav_rect.bottom() - 0.5),
                        egui::pos2(nav_rect.right(), nav_rect.bottom() - 0.5),
                    ],
                    Stroke::new(1.0, border),
                );
            });

        if let Some(index) = close_tab {
            self.close_tab(index);
        }
        if let Some((action, index)) = tab_menu_action
            && index < self.tabs.len()
        {
            match action {
                TabMenuAction::Duplicate => {
                    let location = self.tabs[index].location.clone();
                    self.open_new_tab_location(location);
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
            if delta.abs() > 40.0
                && index < self.tabs.len()
                && let Some(path) = self.tabs[index].current_dir().map(Path::to_path_buf)
            {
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

fn toolbar_text_field(
    ui: &mut egui::Ui,
    width: f32,
    dark_mode: bool,
    border: Color32,
    add_edit: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, TOOLBAR_CONTROL_HEIGHT), Sense::hover());
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let stroke_idx = ui.painter().add(egui::Shape::Noop);

    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(8.0, 3.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let response = add_edit(&mut child);

    let stroke_color = if response.has_focus() {
        ui.visuals().hyperlink_color
    } else {
        border
    };
    ui.painter().set(
        bg_idx,
        egui::epaint::RectShape::filled(
            rect,
            egui::CornerRadius::same(INPUT_CORNER_RADIUS),
            text_edit_bg(dark_mode),
        ),
    );
    ui.painter().set(
        stroke_idx,
        egui::epaint::RectShape::stroke(
            rect,
            egui::CornerRadius::same(INPUT_CORNER_RADIUS),
            Stroke::new(1.0, stroke_color),
            egui::StrokeKind::Inside,
        ),
    );

    response
}

fn new_tab_button(ui: &mut egui::Ui, lang: Lang) -> egui::Response {
    let s = lang.strings();
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(TAB_HEIGHT, TAB_HEIGHT), Sense::click());
    let hovered = response.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(
            rect.shrink(2.0),
            egui::CornerRadius::same(5),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let color = if hovered {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let center = rect.center();
    let half = 4.5;
    let stroke = Stroke::new(1.5, color);
    painter.line_segment(
        [
            egui::pos2(center.x - half, center.y),
            egui::pos2(center.x + half, center.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x, center.y - half),
            egui::pos2(center.x, center.y + half),
        ],
        stroke,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, s.tab_new));
    response.on_hover_text(s.tab_new_tooltip)
}

fn breadcrumb_pill(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let font = egui::FontId::proportional(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new((galley.size().x + 14.0).max(20.0), 22.0),
        Sense::click(),
    );
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(5),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };
    painter.galley(
        egui::pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
}

fn trash_breadcrumb_pill(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let font = egui::FontId::proportional(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let icon_space = 18.0;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new((icon_space + galley.size().x + 16.0).max(40.0), 22.0),
        Sense::click(),
    );
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(5),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 14.0, rect.center().y),
        Vec2::splat(13.5),
    );
    paint_link_icon(LinkIcon::Trash, painter, icon_rect, color);
    painter.galley(
        egui::pos2(
            rect.left() + 25.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
}

fn tab_close_button(ui: &mut egui::Ui, tint: Color32, lang: Lang) -> egui::Response {
    let s = lang.strings();
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
    let hovered = response.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(4),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let color = if hovered {
        ui.visuals().error_fg_color
    } else {
        tint
    };
    let icon_rect = rect.shrink(5.0);
    paint_panel_icon(
        PanelIcon::Close,
        &painter.with_clip_rect(icon_rect),
        icon_rect,
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, s.tab_close));
    response.on_hover_text(s.tab_close_tooltip)
}

fn tab_chip(
    ui: &mut egui::Ui,
    title: &str,
    active: bool,
    secondary: bool,
    tooltip: &str,
    lang: Lang,
) -> (egui::Rect, egui::Response, egui::Response) {
    let dark_mode = ui.visuals().dark_mode;
    let strong_text = ui.visuals().strong_text_color();
    let weak_text = ui.visuals().weak_text_color();
    let raised = surface_raised(dark_mode);
    let border = border_color(dark_mode);
    let (fill, stroke_color, text_color) = if active {
        (raised, border, strong_text)
    } else if secondary {
        (
            Color32::TRANSPARENT,
            ui.visuals().hyperlink_color,
            ui.visuals().text_color(),
        )
    } else {
        (Color32::TRANSPARENT, Color32::TRANSPARENT, weak_text)
    };

    let corner_radius = egui::CornerRadius {
        nw: 6,
        ne: 6,
        sw: 0,
        se: 0,
    };

    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke_color))
        .corner_radius(corner_radius)
        .inner_margin(Margin {
            left: 12,
            right: 6,
            top: 0,
            bottom: 0,
        });

    let frame_response = frame.show(ui, |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(0.0, TAB_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let mut text = RichText::new(title).size(13.0).color(text_color);
                if active {
                    text = text.strong();
                }
                let title_response = ui.add(
                    egui::Button::new(text)
                        .frame(false)
                        .min_size(Vec2::new(0.0, TAB_HEIGHT - 2.0)),
                );
                let close_response = tab_close_button(ui, text_color, lang);
                (title_response, close_response)
            },
        )
        .inner
    });

    let rect = frame_response.response.rect;
    if active {
        // Elimina el borde inferior de la pestaña activa para fusionarla con la barra de navegación.
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(rect.left() + 1.0, rect.bottom() - 2.0),
                egui::pos2(rect.right() - 1.0, rect.bottom() + 0.5),
            ),
            egui::CornerRadius::ZERO,
            raised,
        );
    } else if frame_response.response.hovered() || frame_response.inner.0.hovered() {
        ui.painter().rect_filled(
            rect.shrink2(Vec2::new(0.0, 2.0)),
            egui::CornerRadius::same(6),
            ui.visuals().widgets.hovered.weak_bg_fill.gamma_multiply(0.55),
        );
    }

    let inner = frame_response.inner;
    (rect, inner.0.on_hover_text(tooltip), inner.1)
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
