//! Iconos vectoriales dibujados con egui.

use eframe::egui::{self, Color32, Sense, Stroke, Vec2};

#[derive(Clone, Copy, Debug)]
pub(crate) enum ToolbarIcon {
    Back,
    Forward,
    Up,
    Reload,
    Recursive,
    Preview,
    ViewMode,
}

pub(crate) fn icon_button(
    ui: &mut egui::Ui,
    icon: ToolbarIcon,
    tooltip: &str,
    label: &str,
    enabled: bool,
    active: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), sense);
    let visuals = ui.visuals();
    let color = if !enabled {
        visuals.weak_text_color()
    } else if active {
        visuals.hyperlink_color
    } else if response.hovered() {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };

    if active || (enabled && response.hovered()) {
        let fill = if active {
            visuals.widgets.active.weak_bg_fill
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(6), fill);
    }

    let icon_rect = rect.shrink(5.5);
    paint_toolbar_icon(
        icon,
        &ui.painter().with_clip_rect(icon_rect),
        icon_rect,
        color,
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    response.on_hover_text(tooltip)
}

pub(crate) fn paint_toolbar_icon(
    icon: ToolbarIcon,
    painter: &egui::Painter,
    rect: egui::Rect,
    color: Color32,
) {
    let stroke = Stroke::new(1.6, color);
    let center = rect.center();
    let r = rect.shrink(1.0);

    match icon {
        ToolbarIcon::Back | ToolbarIcon::Forward => {
            let flip = if matches!(icon, ToolbarIcon::Back) {
                1.0
            } else {
                -1.0
            };
            let tip = egui::pos2(center.x - flip * r.width() * 0.31, center.y);
            let tail = egui::pos2(center.x + flip * r.width() * 0.31, center.y);
            painter.line_segment([tail, tip], stroke);
            painter.line_segment([tip, tip + Vec2::new(flip * 5.0, -4.5)], stroke);
            painter.line_segment([tip, tip + Vec2::new(flip * 5.0, 4.5)], stroke);
        }
        ToolbarIcon::Up => {
            let tip = egui::pos2(center.x, center.y - r.height() * 0.34);
            let tail = egui::pos2(center.x, center.y + r.height() * 0.34);
            painter.line_segment([tail, tip], stroke);
            painter.line_segment([tip, tip + Vec2::new(-4.5, 5.0)], stroke);
            painter.line_segment([tip, tip + Vec2::new(4.5, 5.0)], stroke);
        }
        ToolbarIcon::Reload => {
            let radius = r.width().min(r.height()) * 0.34;
            let start = -std::f32::consts::FRAC_PI_2;
            let sweep = std::f32::consts::TAU * 0.82;
            let mut points = Vec::with_capacity(25);
            for step in 0..=24 {
                let angle = start + sweep * step as f32 / 24.0;
                points.push(center + Vec2::new(angle.cos(), angle.sin()) * radius);
            }
            painter.add(egui::Shape::line(points, stroke));

            let tip = center + Vec2::new(start.cos(), start.sin()) * radius;
            let tangent = Vec2::new(-start.sin(), start.cos());
            let normal = Vec2::new(start.cos(), start.sin());
            painter.line_segment([tip, tip - tangent * 5.0 + normal * 3.4], stroke);
            painter.line_segment([tip, tip - tangent * 5.0 - normal * 3.4], stroke);
        }
        ToolbarIcon::Recursive => {
            let lens_center = center + Vec2::new(-1.5, -1.5);
            painter.circle_stroke(lens_center, 4.9, stroke);
            painter.line_segment(
                [
                    lens_center + Vec2::new(3.4, 3.4),
                    center + Vec2::new(5.6, 5.6),
                ],
                Stroke::new(2.0, color),
            );
            painter.line_segment(
                [
                    lens_center + Vec2::new(-2.3, 0.8),
                    lens_center + Vec2::new(0.0, 0.8),
                ],
                Stroke::new(1.2, color),
            );
            painter.line_segment(
                [
                    lens_center + Vec2::new(0.0, 0.8),
                    lens_center + Vec2::new(0.0, -1.8),
                ],
                Stroke::new(1.2, color),
            );
        }
        ToolbarIcon::Preview => {
            let eye_width = r.width() * 0.82;
            let eye_height = r.height() * 0.28;
            let mut outline = Vec::with_capacity(34);
            for step in 0..=16 {
                let t = step as f32 / 16.0;
                outline.push(egui::pos2(
                    center.x - eye_width / 2.0 + eye_width * t,
                    center.y - (std::f32::consts::PI * t).sin() * eye_height,
                ));
            }
            for step in (0..=16).rev() {
                let t = step as f32 / 16.0;
                outline.push(egui::pos2(
                    center.x - eye_width / 2.0 + eye_width * t,
                    center.y + (std::f32::consts::PI * t).sin() * eye_height,
                ));
            }
            painter.add(egui::Shape::closed_line(outline, stroke));
            painter.circle_filled(center, 1.7, color);
        }
        ToolbarIcon::ViewMode => {
            let size = 5.4;
            let gap = 2.2;
            let origin = center - Vec2::splat((size * 2.0 + gap) / 2.0);
            for row in 0..2 {
                for column in 0..2 {
                    let min =
                        origin + Vec2::new(column as f32 * (size + gap), row as f32 * (size + gap));
                    painter.rect_stroke(
                        egui::Rect::from_min_size(min, Vec2::splat(size)),
                        egui::CornerRadius::same(1),
                        Stroke::new(1.1, color),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
    }
}

/// Flecha compacta para indicar la columna y dirección de ordenación.
pub(crate) fn paint_sort_indicator(
    painter: &egui::Painter,
    rect: egui::Rect,
    ascending: bool,
    color: Color32,
) {
    let center = rect.center();
    let size = rect.width().min(rect.height()) * 0.30;
    let direction = if ascending { -1.0 } else { 1.0 };
    let tip = egui::pos2(center.x, center.y + direction * size);
    let stroke = Stroke::new(1.5, color);

    painter.line_segment(
        [
            egui::pos2(center.x - size * 0.78, center.y - direction * size * 0.42),
            tip,
        ],
        stroke,
    );
    painter.line_segment(
        [
            tip,
            egui::pos2(center.x + size * 0.78, center.y - direction * size * 0.42),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x, center.y - direction * size * 0.55),
            egui::pos2(center.x, center.y + direction * size * 0.35),
        ],
        Stroke::new(1.2, color),
    );
}

/// Separador vectorial `>` de los breadcrumbs.
pub(crate) fn paint_breadcrumb_separator(
    painter: &egui::Painter,
    rect: egui::Rect,
    color: Color32,
) {
    let center = rect.center();
    let half_height = rect.height() * 0.20;
    let half_width = rect.width() * 0.20;
    let stroke = Stroke::new(1.2, color);

    painter.line_segment(
        [
            egui::pos2(center.x - half_width, center.y - half_height),
            egui::pos2(center.x + half_width, center.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(center.x + half_width, center.y),
            egui::pos2(center.x - half_width, center.y + half_height),
        ],
        stroke,
    );
}

pub(crate) fn settings_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));

    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(6),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }

    let center = rect.center();
    let painter = ui.painter().with_clip_rect(rect);
    let radius = 6.0;
    let stroke = Stroke::new(1.4, color);
    painter.circle_stroke(center, radius, stroke);
    painter.circle_stroke(center, 2.2, stroke);

    for tooth in 0..8 {
        let angle = std::f32::consts::TAU * tooth as f32 / 8.0;
        let inner = center + Vec2::new(angle.cos(), angle.sin()) * (radius + 0.2);
        let outer = center + Vec2::new(angle.cos(), angle.sin()) * (radius + 2.6);
        painter.line_segment([inner, outer], stroke);
    }

    response
}

/// Iconos vectoriales usados por el panel de transferencias y los ajustes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PanelIcon {
    ChevronDown,
    ChevronUp,
    Minimize,
    Pause,
    Play,
    Close,
}

pub(crate) fn paint_panel_icon(
    icon: PanelIcon,
    painter: &egui::Painter,
    rect: egui::Rect,
    color: Color32,
) {
    let stroke = Stroke::new(1.6, color);
    let center = rect.center();
    let r = rect.shrink(1.5);

    match icon {
        PanelIcon::ChevronDown | PanelIcon::ChevronUp => {
            let direction = if matches!(icon, PanelIcon::ChevronDown) {
                1.0
            } else {
                -1.0
            };
            let half_width = r.width() * 0.28;
            let half_height = r.height() * 0.16;
            let tip = center + Vec2::new(0.0, half_height * direction);
            painter.line_segment(
                [
                    center + Vec2::new(-half_width, -half_height * direction),
                    tip,
                ],
                stroke,
            );
            painter.line_segment(
                [
                    tip,
                    center + Vec2::new(half_width, -half_height * direction),
                ],
                stroke,
            );
        }
        PanelIcon::Minimize => {
            let half_width = r.width() * 0.32;
            painter.line_segment(
                [
                    center + Vec2::new(-half_width, 0.0),
                    center + Vec2::new(half_width, 0.0),
                ],
                Stroke::new(1.8, color),
            );
        }
        PanelIcon::Pause => {
            let bar_width = (r.width() * 0.16).max(2.0);
            let bar_height = r.height() * 0.58;
            let gap = bar_width * 1.15;
            for side in [-1.0_f32, 1.0] {
                let x = center.x + side * (gap / 2.0 + bar_width / 2.0);
                painter.rect_filled(
                    egui::Rect::from_center_size(
                        egui::pos2(x, center.y),
                        Vec2::new(bar_width, bar_height),
                    ),
                    egui::CornerRadius::same(1),
                    color,
                );
            }
        }
        PanelIcon::Play => {
            let half_height = r.height() * 0.30;
            let half_width = r.width() * 0.28;
            let points = vec![
                egui::pos2(center.x - half_width * 0.7, center.y - half_height),
                egui::pos2(center.x + half_width, center.y),
                egui::pos2(center.x - half_width * 0.7, center.y + half_height),
            ];
            painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        }
        PanelIcon::Close => {
            let offset = r.width().min(r.height()) * 0.30;
            painter.line_segment(
                [
                    center + Vec2::new(-offset, -offset),
                    center + Vec2::new(offset, offset),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    center + Vec2::new(-offset, offset),
                    center + Vec2::new(offset, -offset),
                ],
                stroke,
            );
        }
    }
}

pub(crate) fn panel_icon_button(
    ui: &mut egui::Ui,
    icon: PanelIcon,
    tooltip: &str,
    dark_mode: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let (base, hover, border) = panel_button_colors(dark_mode, false);
    let accent = ui.visuals().hyperlink_color;
    let highlighted = response.hovered() || response.has_focus();
    let fill = if highlighted { hover } else { base };
    let stroke = Stroke::new(1.0, if highlighted { accent } else { border });
    let color = if highlighted {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };

    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::same(5), fill);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(5),
        stroke,
        egui::StrokeKind::Inside,
    );
    let icon_rect = rect.shrink(5.5);
    paint_panel_icon(icon, &painter.with_clip_rect(icon_rect), icon_rect, color);

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tooltip));
    response.on_hover_text(tooltip)
}

pub(crate) fn panel_action_button(
    ui: &mut egui::Ui,
    icon: PanelIcon,
    text: &str,
    tooltip: &str,
    danger: bool,
    dark_mode: bool,
) -> egui::Response {
    let font = egui::FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, ui.visuals().text_color());
    let size = Vec2::new(galley.size().x + 34.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let (base, hover, border) = panel_button_colors(dark_mode, danger);
    let accent = ui.visuals().hyperlink_color;
    let highlighted = response.hovered() || response.has_focus();
    let fill = if highlighted { hover } else { base };
    let stroke = Stroke::new(1.0, if highlighted { accent } else { border });

    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::same(5), fill);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(5),
        stroke,
        egui::StrokeKind::Inside,
    );
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 14.0, rect.center().y),
        Vec2::splat(13.0),
    );
    paint_panel_icon(
        icon,
        &painter.with_clip_rect(icon_rect),
        icon_rect,
        ui.visuals().text_color(),
    );
    painter.galley(
        egui::pos2(rect.left() + 25.0, rect.center().y - galley.size().y / 2.0),
        galley,
        ui.visuals().text_color(),
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    response.on_hover_text(tooltip)
}

fn panel_button_colors(dark_mode: bool, danger: bool) -> (Color32, Color32, Color32) {
    let base = if danger {
        if dark_mode {
            Color32::from_rgb(58, 42, 45)
        } else {
            Color32::from_rgb(253, 238, 239)
        }
    } else if dark_mode {
        Color32::from_rgb(48, 53, 62)
    } else {
        Color32::from_rgb(238, 241, 246)
    };
    let hover = if danger {
        if dark_mode {
            Color32::from_rgb(92, 48, 52)
        } else {
            Color32::from_rgb(250, 214, 217)
        }
    } else if dark_mode {
        Color32::from_rgb(61, 68, 80)
    } else {
        Color32::from_rgb(226, 230, 238)
    };
    let border = if dark_mode {
        Color32::from_rgb(75, 82, 94)
    } else {
        Color32::from_rgb(200, 205, 214)
    };
    (base, hover, border)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum SettingsIcon {
    Appearance,
    Files,
    Integrations,
    QuickAccess,
    Updates,
}

pub(crate) fn settings_tab_button(
    ui: &mut egui::Ui,
    icon: SettingsIcon,
    label: &str,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(145.0, 30.0), Sense::click());
    let visuals = ui.visuals();
    let accent = visuals.hyperlink_color;
    let highlighted = response.hovered() || response.has_focus();

    if selected {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(6),
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 34),
        );
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + 1.0, rect.top() + 5.0),
                Vec2::new(2.5, rect.height() - 10.0),
            ),
            egui::CornerRadius::same(1),
            accent,
        );
    } else if highlighted {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(6),
            visuals.widgets.hovered.weak_bg_fill,
        );
    }

    let color = if selected {
        accent
    } else {
        visuals.text_color()
    };
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 18.0, rect.center().y),
        Vec2::splat(17.0),
    );
    let painter = ui.painter();
    paint_settings_icon(icon, &painter.with_clip_rect(icon_rect), icon_rect, color);
    painter.text(
        egui::pos2(rect.left() + 33.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        color,
    );

    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    response
}

pub(crate) fn settings_close_button(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(4),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let icon_rect = rect.shrink(7.0);
    paint_panel_icon(
        PanelIcon::Close,
        &ui.painter().with_clip_rect(icon_rect),
        icon_rect,
        ui.visuals().text_color(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response.on_hover_text(tooltip)
}

fn paint_settings_icon(
    icon: SettingsIcon,
    painter: &egui::Painter,
    rect: egui::Rect,
    color: Color32,
) {
    let stroke = Stroke::new(1.5, color);
    let center = rect.center();
    let r = rect.shrink(1.0);

    match icon {
        SettingsIcon::Appearance => {
            let radius = r.width().min(r.height()) * 0.40;
            painter.circle_stroke(center, radius, stroke);
            let mut points = Vec::with_capacity(14);
            for step in 0..=12 {
                let angle =
                    -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * step as f32 / 12.0;
                points.push(center + Vec2::new(angle.cos(), angle.sin()) * (radius - 0.8));
            }
            painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        }
        SettingsIcon::Files => {
            let page = egui::Rect::from_min_max(
                egui::pos2(r.left() + 3.0, r.top() + 1.0),
                egui::pos2(r.right() - 3.0, r.bottom() - 1.0),
            );
            painter.rect_stroke(
                page,
                egui::CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            for offset in [4.5, 8.0] {
                painter.line_segment(
                    [
                        egui::pos2(page.left() + 3.0, page.top() + offset),
                        egui::pos2(page.right() - 3.0, page.top() + offset),
                    ],
                    Stroke::new(1.1, color),
                );
            }
            painter.line_segment(
                [
                    egui::pos2(page.left() + 3.0, page.bottom() - 4.0),
                    egui::pos2(page.center().x + 1.0, page.bottom() - 4.0),
                ],
                Stroke::new(1.1, color),
            );
        }
        SettingsIcon::Integrations => {
            let radius = r.width().min(r.height()) * 0.32;
            painter.circle_stroke(center, radius, stroke);
            painter.circle_stroke(center, radius * 0.38, stroke);
            for tooth in 0..8 {
                let angle = std::f32::consts::TAU * tooth as f32 / 8.0;
                let inner = center + Vec2::new(angle.cos(), angle.sin()) * (radius + 0.3);
                let outer = center + Vec2::new(angle.cos(), angle.sin()) * (radius + 2.3);
                painter.line_segment([inner, outer], Stroke::new(1.4, color));
            }
        }
        SettingsIcon::QuickAccess => {
            let mut points = Vec::with_capacity(10);
            for step in 0..10 {
                let angle =
                    -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * step as f32 / 10.0;
                let radius = if step % 2 == 0 {
                    r.width() * 0.44
                } else {
                    r.width() * 0.19
                };
                points.push(center + Vec2::new(angle.cos(), angle.sin()) * radius);
            }
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        SettingsIcon::Updates => {
            let radius = r.width().min(r.height()) * 0.36;
            let start = -std::f32::consts::FRAC_PI_2;
            let sweep = std::f32::consts::TAU * 0.82;
            let mut points = Vec::with_capacity(25);
            for step in 0..=24 {
                let angle = start + sweep * step as f32 / 24.0;
                points.push(center + Vec2::new(angle.cos(), angle.sin()) * radius);
            }
            painter.add(egui::Shape::line(points, stroke));
            let tip = center + Vec2::new(start.cos(), start.sin()) * radius;
            let tangent = Vec2::new(-start.sin(), start.cos());
            let normal = Vec2::new(start.cos(), start.sin());
            painter.line_segment([tip, tip - tangent * 4.5 + normal * 3.0], stroke);
            painter.line_segment([tip, tip - tangent * 4.5 - normal * 3.0], stroke);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum LinkIcon {
    Home,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    Favorite,
    Drive,
    Network,
    Trash,
}

pub(crate) fn paint_link_icon(
    icon: LinkIcon,
    painter: &egui::Painter,
    rect: egui::Rect,
    color: Color32,
) {
    let r = rect.shrink(1.0);
    let center = r.center();
    let stroke = Stroke::new(1.5, color);

    match icon {
        LinkIcon::Home => {
            let roof = vec![
                egui::pos2(center.x, r.top()),
                egui::pos2(r.right(), r.top() + r.height() * 0.45),
                egui::pos2(r.left(), r.top() + r.height() * 0.45),
            ];
            painter.add(egui::Shape::convex_polygon(roof, color, Stroke::NONE));
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(r.left() + 3.0, r.top() + r.height() * 0.45),
                    egui::pos2(r.right() - 3.0, r.bottom()),
                ),
                egui::CornerRadius::same(1),
                color,
            );
        }
        LinkIcon::Desktop => {
            let screen = egui::Rect::from_min_max(
                egui::pos2(r.left() + 1.0, r.top() + 2.0),
                egui::pos2(r.right() - 1.0, r.bottom() - 4.0),
            );
            painter.rect_stroke(
                screen,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, screen.bottom()),
                    egui::pos2(center.x, r.bottom() - 1.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x - 4.0, r.bottom() - 1.0),
                    egui::pos2(center.x + 4.0, r.bottom() - 1.0),
                ],
                stroke,
            );
        }
        LinkIcon::Downloads => {
            let top = r.top() + 1.0;
            let bottom = r.bottom() - 3.0;
            painter.line_segment(
                [egui::pos2(center.x, top), egui::pos2(center.x, bottom)],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x - 3.5, bottom - 3.5),
                    egui::pos2(center.x, bottom),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x + 3.5, bottom - 3.5),
                    egui::pos2(center.x, bottom),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(r.left() + 2.0, r.bottom()),
                    egui::pos2(r.right() - 2.0, r.bottom()),
                ],
                stroke,
            );
        }
        LinkIcon::Documents => {
            let page = egui::Rect::from_min_max(
                egui::pos2(r.left() + 4.0, r.top() + 1.0),
                egui::pos2(r.right() - 4.0, r.bottom()),
            );
            painter.rect_stroke(
                page,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            for offset in [4.0, 7.0, 10.0] {
                painter.line_segment(
                    [
                        egui::pos2(page.left() + 2.0, page.top() + offset),
                        egui::pos2(page.right() - 2.0, page.top() + offset),
                    ],
                    Stroke::new(1.0, color),
                );
            }
        }
        LinkIcon::Pictures => {
            let picture = r.shrink(2.0);
            painter.rect_stroke(
                picture,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(
                egui::pos2(picture.right() - 4.0, picture.top() + 4.0),
                1.3,
                color,
            );
            painter.line_segment(
                [
                    egui::pos2(picture.left() + 2.0, picture.bottom() - 2.0),
                    egui::pos2(picture.center().x, picture.center().y + 1.0),
                ],
                Stroke::new(1.0, color),
            );
            painter.line_segment(
                [
                    egui::pos2(picture.center().x, picture.center().y + 1.0),
                    egui::pos2(picture.right() - 2.0, picture.bottom() - 2.0),
                ],
                Stroke::new(1.0, color),
            );
        }
        LinkIcon::Music => {
            painter.circle_filled(egui::pos2(r.left() + 5.0, r.bottom() - 4.0), 2.2, color);
            painter.line_segment(
                [
                    egui::pos2(r.left() + 7.0, r.bottom() - 4.0),
                    egui::pos2(r.left() + 7.0, r.top() + 2.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(r.left() + 7.0, r.top() + 2.0),
                    egui::pos2(r.right() - 2.0, r.top() + 4.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(r.right() - 2.0, r.top() + 4.0),
                    egui::pos2(r.right() - 2.0, r.top() + 8.0),
                ],
                stroke,
            );
        }
        LinkIcon::Videos => {
            let play = vec![
                egui::pos2(r.left() + 4.0, r.top() + 2.0),
                egui::pos2(r.right() - 3.0, center.y),
                egui::pos2(r.left() + 4.0, r.bottom() - 2.0),
            ];
            painter.add(egui::Shape::convex_polygon(play, color, Stroke::NONE));
        }
        LinkIcon::Favorite => {
            let points = vec![
                egui::pos2(center.x, r.top() + 1.0),
                egui::pos2(r.right() - 1.0, center.y),
                egui::pos2(center.x, r.bottom() - 1.0),
                egui::pos2(r.left() + 1.0, center.y),
            ];
            painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        }
        LinkIcon::Drive => {
            let body = egui::Rect::from_min_max(
                egui::pos2(r.left() + 1.0, r.top() + 4.0),
                egui::pos2(r.right() - 1.0, r.bottom() - 4.0),
            );
            painter.rect_stroke(
                body,
                egui::CornerRadius::same(2),
                Stroke::new(1.3, color),
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(egui::pos2(body.right() - 3.0, body.center().y), 1.2, color);
            painter.line_segment(
                [
                    egui::pos2(body.left() + 2.5, body.center().y),
                    egui::pos2(body.right() - 6.0, body.center().y),
                ],
                Stroke::new(1.0, color),
            );
        }
        LinkIcon::Network => {
            let radius = r.width() * 0.42;
            painter.circle_stroke(center, radius, Stroke::new(1.2, color));
            painter.line_segment(
                [
                    egui::pos2(center.x - radius, center.y),
                    egui::pos2(center.x + radius, center.y),
                ],
                Stroke::new(1.0, color),
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, center.y - radius),
                    egui::pos2(center.x, center.y + radius),
                ],
                Stroke::new(1.0, color),
            );
        }
        LinkIcon::Trash => {
            let body = egui::Rect::from_min_max(
                egui::pos2(r.left() + 3.0, r.top() + 5.0),
                egui::pos2(r.right() - 3.0, r.bottom()),
            );
            painter.rect_stroke(
                body,
                egui::CornerRadius::same(1),
                Stroke::new(1.2, color),
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    egui::pos2(r.left() + 1.5, body.top()),
                    egui::pos2(r.right() - 1.5, body.top()),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x - 3.0, r.top() + 2.0),
                    egui::pos2(center.x + 3.0, r.top() + 2.0),
                ],
                stroke,
            );
            for offset in [-2.5_f32, 0.0, 2.5] {
                painter.line_segment(
                    [
                        egui::pos2(center.x + offset, body.top() + 3.0),
                        egui::pos2(center.x + offset, body.bottom() - 2.5),
                    ],
                    Stroke::new(0.9, color),
                );
            }
        }
    }
}

pub(crate) fn paint_entry_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    is_dir: bool,
    name: &str,
    dark_mode: bool,
) {
    let w = rect.width();
    let h = rect.height();
    let scale = (w.min(h) / 16.0).max(0.75);

    if is_dir {
        let color = if dark_mode {
            Color32::from_rgb(228, 182, 98)
        } else {
            Color32::from_rgb(200, 144, 44)
        };
        let tab_color = if dark_mode {
            Color32::from_rgb(206, 158, 76)
        } else {
            Color32::from_rgb(176, 122, 32)
        };
        let pad_x = (w * 0.07).max(1.0);
        let tab_radius = (1.5 * scale).round().clamp(1.0, 4.0) as u8;
        let body_radius = (2.0 * scale).round().clamp(2.0, 5.0) as u8;
        let tab = egui::Rect::from_min_max(
            egui::pos2(rect.left() + pad_x, rect.top() + h * 0.14),
            egui::pos2(rect.left() + w * 0.48, rect.top() + h * 0.36),
        );
        let body = egui::Rect::from_min_max(
            egui::pos2(rect.left() + pad_x, rect.top() + h * 0.27),
            egui::pos2(rect.right() - pad_x, rect.bottom() - h * 0.10),
        );
        painter.rect_filled(tab, egui::CornerRadius::same(tab_radius), tab_color);
        painter.rect_filled(body, egui::CornerRadius::same(body_radius), color);
    } else {
        let outline = if dark_mode {
            Color32::from_rgb(176, 182, 192)
        } else {
            Color32::from_rgb(96, 103, 114)
        };
        let accent = file_accent_color(name, dark_mode);
        let stroke_w = (1.0 * scale).clamp(1.0, 2.0);
        let fold = (w * 0.25).max(3.5);
        let page = egui::Rect::from_min_max(
            egui::pos2(rect.left() + w * 0.18, rect.top() + h * 0.08),
            egui::pos2(rect.right() - w * 0.14, rect.bottom() - h * 0.08),
        );
        painter.rect_stroke(
            page,
            egui::CornerRadius::same((1.5 * scale).round().clamp(1.0, 4.0) as u8),
            Stroke::new(stroke_w, outline),
            egui::StrokeKind::Inside,
        );
        painter.line_segment(
            [
                egui::pos2(page.right() - fold, page.top()),
                egui::pos2(page.right() - fold, page.top() + fold),
            ],
            Stroke::new(stroke_w, outline),
        );
        painter.line_segment(
            [
                egui::pos2(page.right() - fold, page.top() + fold),
                egui::pos2(page.right(), page.top() + fold),
            ],
            Stroke::new(stroke_w, outline),
        );
        painter.line_segment(
            [
                egui::pos2(page.left() + 2.0 * scale, page.bottom() - 3.0 * scale),
                egui::pos2(page.right() - 2.0 * scale, page.bottom() - 3.0 * scale),
            ],
            Stroke::new((2.0 * scale).clamp(1.8, 3.5), accent),
        );
    }
}

pub(crate) fn file_accent_color(name: &str, dark_mode: bool) -> Color32 {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return muted_file_color(dark_mode);
    };

    if extension_in(
        extension,
        &[
            "png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico", "avif", "tif", "tiff",
        ],
    ) {
        Color32::from_rgb(76, 190, 174)
    } else if extension_in(
        extension,
        &[
            "rs", "py", "js", "ts", "jsx", "tsx", "html", "htm", "css", "json", "toml", "yaml",
            "yml", "xml", "md", "c", "h", "cpp", "hpp", "java", "cs", "go", "php", "sh", "bat",
            "ps1", "sql",
        ],
    ) {
        Color32::from_rgb(104, 158, 242)
    } else if extension_in(
        extension,
        &["mp4", "mkv", "avi", "mov", "webm", "wmv", "m4v"],
    ) {
        Color32::from_rgb(174, 132, 242)
    } else if extension_in(
        extension,
        &["mp3", "wav", "flac", "ogg", "m4a", "aac", "wma"],
    ) {
        Color32::from_rgb(112, 198, 130)
    } else if extension_in(
        extension,
        &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso"],
    ) {
        Color32::from_rgb(226, 160, 82)
    } else if extension_in(extension, &["exe", "msi", "com", "bat"]) {
        Color32::from_rgb(235, 112, 104)
    } else {
        muted_file_color(dark_mode)
    }
}

pub(crate) fn muted_file_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(160, 166, 176)
    } else {
        Color32::from_rgb(118, 125, 136)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextMenuIcon {
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    Open,
    OpenNewTab,
    Pin,
    Unpin,
    CopyPath,
    NewFolder,
    NewFile,
    Refresh,
    Archive,
    Terminal,
    Notepad,
    VsCode,
    Media,
    Shield,
    Properties,
}

pub(crate) fn paint_context_menu_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: ContextMenuIcon,
    color: Color32,
) {
    let r = rect.shrink(1.0);
    let c = r.center();
    let w = r.width();
    let h = r.height();
    let stroke = Stroke::new(1.35, color);
    let thin = Stroke::new(1.15, color);

    match icon {
        ContextMenuIcon::Cut => {
            // Tijeras: dos aros abajo + dos hojas cruzadas arriba.
            let ring_r = (w.min(h) * 0.16).max(2.0);
            let left_ring = egui::pos2(r.left() + w * 0.27, r.bottom() - h * 0.22);
            let right_ring = egui::pos2(r.right() - w * 0.27, r.bottom() - h * 0.22);
            painter.circle_stroke(left_ring, ring_r, thin);
            painter.circle_stroke(right_ring, ring_r, thin);
            painter.line_segment(
                [
                    left_ring + Vec2::new(ring_r * 0.6, -ring_r * 0.7),
                    egui::pos2(r.right() - w * 0.22, r.top() + h * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    right_ring + Vec2::new(-ring_r * 0.6, -ring_r * 0.7),
                    egui::pos2(r.left() + w * 0.22, r.top() + h * 0.14),
                ],
                stroke,
            );
        }
        ContextMenuIcon::Copy => {
            // Dos hojas superpuestas.
            let back = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.30, r.top() + h * 0.08),
                egui::pos2(r.right() - w * 0.08, r.bottom() - h * 0.28),
            );
            let front = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.10, r.top() + h * 0.28),
                egui::pos2(r.right() - w * 0.28, r.bottom() - h * 0.08),
            );
            painter.rect_stroke(
                back,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                front,
                egui::CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        ContextMenuIcon::Paste => {
            // Portapapeles con pinza superior.
            let board = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.16, r.top() + h * 0.20),
                egui::pos2(r.right() - w * 0.16, r.bottom() - h * 0.08),
            );
            let clip = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.34, r.top() + h * 0.08),
                egui::pos2(r.right() - w * 0.34, r.top() + h * 0.28),
            );
            painter.rect_stroke(
                board,
                egui::CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                clip,
                egui::CornerRadius::same(1),
                thin,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    egui::pos2(board.left() + 2.5, c.y + h * 0.04),
                    egui::pos2(board.right() - 2.5, c.y + h * 0.04),
                ],
                thin,
            );
            painter.line_segment(
                [
                    egui::pos2(board.left() + 2.5, c.y + h * 0.22),
                    egui::pos2(board.right() - 4.0, c.y + h * 0.22),
                ],
                thin,
            );
        }
        ContextMenuIcon::Rename => {
            // Caja de texto con cursor I-beam estilo Windows 11.
            let box_rect = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.08, r.top() + h * 0.26),
                egui::pos2(r.right() - w * 0.08, r.bottom() - h * 0.26),
            );
            painter.rect_stroke(
                box_rect,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            let cursor_x = r.left() + w * 0.62;
            painter.line_segment(
                [
                    egui::pos2(cursor_x, r.top() + h * 0.12),
                    egui::pos2(cursor_x, r.bottom() - h * 0.12),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(cursor_x - 2.2, r.top() + h * 0.12),
                    egui::pos2(cursor_x + 2.2, r.top() + h * 0.12),
                ],
                thin,
            );
            painter.line_segment(
                [
                    egui::pos2(cursor_x - 2.2, r.bottom() - h * 0.12),
                    egui::pos2(cursor_x + 2.2, r.bottom() - h * 0.12),
                ],
                thin,
            );
        }
        ContextMenuIcon::Delete => {
            // Papelera limpia con tapa y dos líneas interiores.
            let lid_y = r.top() + h * 0.24;
            painter.line_segment(
                [
                    egui::pos2(r.left() + w * 0.14, lid_y),
                    egui::pos2(r.right() - w * 0.14, lid_y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(r.left() + w * 0.36, r.top() + h * 0.10),
                    egui::pos2(r.right() - w * 0.36, r.top() + h * 0.10),
                ],
                thin,
            );
            let bin = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.22, lid_y),
                egui::pos2(r.right() - w * 0.22, r.bottom() - h * 0.08),
            );
            painter.rect_stroke(
                bin,
                egui::CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x - w * 0.10, bin.top() + 2.5),
                    egui::pos2(c.x - w * 0.10, bin.bottom() - 2.5),
                ],
                thin,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + w * 0.10, bin.top() + 2.5),
                    egui::pos2(c.x + w * 0.10, bin.bottom() - 2.5),
                ],
                thin,
            );
        }
        ContextMenuIcon::Open => {
            // Flecha saliendo de una caja (abrir).
            let box_rect = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.12, r.top() + h * 0.24),
                egui::pos2(r.right() - w * 0.24, r.bottom() - h * 0.12),
            );
            painter.rect_stroke(
                box_rect,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            let tip = egui::pos2(r.right() - w * 0.10, r.top() + h * 0.12);
            painter.line_segment([egui::pos2(c.x - 1.0, c.y + 1.0), tip], stroke);
            painter.line_segment([tip, tip + Vec2::new(-4.0, 0.0)], stroke);
            painter.line_segment([tip, tip + Vec2::new(0.0, 4.0)], stroke);
        }
        ContextMenuIcon::OpenNewTab => {
            // Pestaña con símbolo '+'.
            let tab = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.10, r.top() + h * 0.18),
                egui::pos2(r.right() - w * 0.10, r.bottom() - h * 0.14),
            );
            painter.rect_stroke(
                tab,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    egui::pos2(tab.left(), tab.top() + h * 0.22),
                    egui::pos2(tab.right(), tab.top() + h * 0.22),
                ],
                thin,
            );
            let plus_c = egui::pos2(c.x, tab.center().y + h * 0.10);
            painter.line_segment(
                [plus_c + Vec2::new(-2.8, 0.0), plus_c + Vec2::new(2.8, 0.0)],
                stroke,
            );
            painter.line_segment(
                [plus_c + Vec2::new(0.0, -2.8), plus_c + Vec2::new(0.0, 2.8)],
                stroke,
            );
        }
        ContextMenuIcon::Pin | ContextMenuIcon::Unpin => {
            // Chincheta minimalista.
            let head_top = r.top() + h * 0.14;
            let bar_y = c.y + h * 0.06;
            painter.line_segment(
                [
                    egui::pos2(r.left() + w * 0.30, head_top),
                    egui::pos2(r.right() - w * 0.30, head_top),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(r.left() + w * 0.36, head_top),
                    egui::pos2(r.left() + w * 0.24, bar_y),
                ],
                thin,
            );
            painter.line_segment(
                [
                    egui::pos2(r.right() - w * 0.36, head_top),
                    egui::pos2(r.right() - w * 0.24, bar_y),
                ],
                thin,
            );
            painter.line_segment(
                [
                    egui::pos2(r.left() + w * 0.20, bar_y),
                    egui::pos2(r.right() - w * 0.20, bar_y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x, bar_y),
                    egui::pos2(c.x, r.bottom() - h * 0.10),
                ],
                stroke,
            );
            if matches!(icon, ContextMenuIcon::Unpin) {
                painter.line_segment(
                    [
                        egui::pos2(r.left() + w * 0.12, r.top() + h * 0.12),
                        egui::pos2(r.right() - w * 0.12, r.bottom() - h * 0.12),
                    ],
                    stroke,
                );
            }
        }
        ContextMenuIcon::CopyPath => {
            // Dos eslabones / ruta entre comillas.
            let left_link = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.10, c.y - h * 0.20),
                egui::pos2(c.x + w * 0.10, c.y + h * 0.20),
            );
            let right_link = egui::Rect::from_min_max(
                egui::pos2(c.x - w * 0.10, c.y - h * 0.20),
                egui::pos2(r.right() - w * 0.10, c.y + h * 0.20),
            );
            painter.rect_stroke(
                left_link,
                egui::CornerRadius::same(4),
                thin,
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                right_link,
                egui::CornerRadius::same(4),
                thin,
                egui::StrokeKind::Inside,
            );
        }
        ContextMenuIcon::NewFolder => {
            let folder = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.10, r.top() + h * 0.24),
                egui::pos2(r.right() - w * 0.10, r.bottom() - h * 0.12),
            );
            painter.rect_stroke(
                folder,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    egui::pos2(folder.left() + 1.0, folder.top()),
                    egui::pos2(folder.left() + w * 0.34, r.top() + h * 0.14),
                ],
                thin,
            );
            let plus = folder.center();
            painter.line_segment(
                [plus + Vec2::new(-2.6, 0.0), plus + Vec2::new(2.6, 0.0)],
                stroke,
            );
            painter.line_segment(
                [plus + Vec2::new(0.0, -2.6), plus + Vec2::new(0.0, 2.6)],
                stroke,
            );
        }
        ContextMenuIcon::NewFile => {
            let page = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.20, r.top() + h * 0.10),
                egui::pos2(r.right() - w * 0.20, r.bottom() - h * 0.10),
            );
            painter.rect_stroke(
                page,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            let plus = page.center();
            painter.line_segment(
                [plus + Vec2::new(-2.4, 0.0), plus + Vec2::new(2.4, 0.0)],
                stroke,
            );
            painter.line_segment(
                [plus + Vec2::new(0.0, -2.4), plus + Vec2::new(0.0, 2.4)],
                stroke,
            );
        }
        ContextMenuIcon::Refresh => {
            let radius = w.min(h) * 0.34;
            let start = -std::f32::consts::FRAC_PI_2;
            let sweep = std::f32::consts::TAU * 0.78;
            let mut points = Vec::with_capacity(20);
            for step in 0..=18 {
                let angle = start + sweep * step as f32 / 18.0;
                points.push(c + Vec2::new(angle.cos(), angle.sin()) * radius);
            }
            painter.add(egui::Shape::line(points, stroke));
            let tip = c + Vec2::new(start.cos(), start.sin()) * radius;
            painter.line_segment([tip, tip + Vec2::new(-3.2, 2.4)], stroke);
            painter.line_segment([tip, tip + Vec2::new(-3.2, -2.2)], stroke);
        }
        ContextMenuIcon::Archive => {
            let box_rect = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.14, r.top() + h * 0.14),
                egui::pos2(r.right() - w * 0.14, r.bottom() - h * 0.14),
            );
            painter.rect_stroke(
                box_rect,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x, box_rect.top()),
                    egui::pos2(c.x, box_rect.bottom()),
                ],
                thin,
            );
            for step in 0..3 {
                let y = box_rect.top() + 2.5 + step as f32 * 3.0;
                painter.line_segment([egui::pos2(c.x - 1.8, y), egui::pos2(c.x + 1.8, y)], thin);
            }
        }
        ContextMenuIcon::Terminal => {
            let frame = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.10, r.top() + h * 0.16),
                egui::pos2(r.right() - w * 0.10, r.bottom() - h * 0.16),
            );
            painter.rect_stroke(
                frame,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            let p1 = egui::pos2(frame.left() + 3.0, frame.top() + 3.0);
            let mid = egui::pos2(frame.left() + 5.8, c.y);
            let p2 = egui::pos2(frame.left() + 3.0, frame.bottom() - 3.0);
            painter.line_segment([p1, mid], stroke);
            painter.line_segment([mid, p2], stroke);
            painter.line_segment(
                [
                    egui::pos2(c.x + 0.5, frame.bottom() - 3.2),
                    egui::pos2(frame.right() - 2.8, frame.bottom() - 3.2),
                ],
                stroke,
            );
        }
        ContextMenuIcon::Notepad => {
            let page = egui::Rect::from_min_max(
                egui::pos2(r.left() + w * 0.18, r.top() + h * 0.10),
                egui::pos2(r.right() - w * 0.18, r.bottom() - h * 0.10),
            );
            painter.rect_stroke(
                page,
                egui::CornerRadius::same(2),
                thin,
                egui::StrokeKind::Inside,
            );
            for offset in [-2.6_f32, 0.0, 2.6] {
                painter.line_segment(
                    [
                        egui::pos2(page.left() + 2.2, c.y + offset),
                        egui::pos2(page.right() - 2.2, c.y + offset),
                    ],
                    thin,
                );
            }
        }
        ContextMenuIcon::VsCode => {
            // Símbolo de código `</>` minimalista.
            let lx = r.left() + w * 0.14;
            let rx = r.right() - w * 0.14;
            painter.line_segment(
                [egui::pos2(lx + 3.2, c.y - 3.2), egui::pos2(lx, c.y)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(lx, c.y), egui::pos2(lx + 3.2, c.y + 3.2)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(rx - 3.2, c.y - 3.2), egui::pos2(rx, c.y)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(rx, c.y), egui::pos2(rx - 3.2, c.y + 3.2)],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + 1.2, r.top() + h * 0.22),
                    egui::pos2(c.x - 1.2, r.bottom() - h * 0.22),
                ],
                thin,
            );
        }
        ContextMenuIcon::Media => {
            let p1 = egui::pos2(r.left() + w * 0.28, r.top() + h * 0.18);
            let p2 = egui::pos2(r.right() - w * 0.20, c.y);
            let p3 = egui::pos2(r.left() + w * 0.28, r.bottom() - h * 0.18);
            painter.add(egui::Shape::closed_line(vec![p1, p2, p3], stroke));
        }
        ContextMenuIcon::Shield => {
            let pts = vec![
                egui::pos2(c.x, r.top() + h * 0.10),
                egui::pos2(r.right() - w * 0.16, r.top() + h * 0.24),
                egui::pos2(r.right() - w * 0.20, c.y + h * 0.14),
                egui::pos2(c.x, r.bottom() - h * 0.10),
                egui::pos2(r.left() + w * 0.20, c.y + h * 0.14),
                egui::pos2(r.left() + w * 0.16, r.top() + h * 0.24),
            ];
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
        ContextMenuIcon::Properties => {
            // Círculo con 'i' de información / propiedades.
            let radius = w.min(h) * 0.40;
            painter.circle_stroke(c, radius, thin);
            painter.circle_filled(egui::pos2(c.x, c.y - radius * 0.42), 1.0, color);
            painter.line_segment(
                [
                    egui::pos2(c.x, c.y - radius * 0.08),
                    egui::pos2(c.x, c.y + radius * 0.48),
                ],
                stroke,
            );
        }
    }
}

fn extension_in(extension: &str, candidates: &[&str]) -> bool {
    candidates
        .iter()
        .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}
