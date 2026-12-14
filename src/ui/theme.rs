//! Tema y estilos globales de la interfaz.

use eframe::egui::{self, Color32, FontId, Margin, Stroke, TextStyle, Vec2};

use crate::config::ThemeMode;

pub(crate) fn detect_system_dark() -> bool {
    !matches!(dark_light::detect(), Ok(dark_light::Mode::Light))
}

pub(crate) fn effective_dark(theme: ThemeMode, system_dark: bool) -> bool {
    match theme {
        ThemeMode::System => system_dark,
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

/// Nivel 1: barra lateral, barra de estado y paneles base.
pub(crate) fn surface_base(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(18, 20, 25)
    } else {
        Color32::from_rgb(237, 241, 246)
    }
}

/// Nivel 2: área principal de archivos.
pub(crate) fn surface_main(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(24, 27, 33)
    } else {
        Color32::from_rgb(247, 249, 252)
    }
}

/// Nivel 3: barra superior, tarjetas y modales.
pub(crate) fn surface_raised(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(34, 38, 46)
    } else {
        Color32::from_rgb(255, 255, 255)
    }
}

pub(crate) fn border_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(51, 65, 85)
    } else {
        Color32::from_rgb(203, 213, 225)
    }
}

pub(crate) fn card_fill(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(41, 46, 56)
    } else {
        Color32::from_rgb(248, 250, 252)
    }
}

pub(crate) fn card_frame(dark_mode: bool) -> egui::Frame {
    egui::Frame::NONE
        .fill(card_fill(dark_mode))
        .stroke(Stroke::new(1.0, border_color(dark_mode)))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 10))
}

pub(crate) fn secondary_text_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(164, 174, 190)
    } else {
        Color32::from_rgb(88, 99, 116)
    }
}

pub(crate) fn content_bg(dark_mode: bool) -> Color32 {
    surface_main(dark_mode)
}

pub(crate) fn text_edit_bg(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(16, 18, 22)
    } else {
        Color32::from_rgb(255, 255, 255)
    }
}

pub(crate) fn pane_frame(focused: bool, dark_mode: bool) -> egui::Frame {
    let border = border_color(dark_mode);
    let (fill, stroke) = if focused {
        (
            surface_raised(dark_mode),
            Stroke::new(1.5, Color32::from_rgb(59, 130, 246)),
        )
    } else {
        (surface_main(dark_mode), Stroke::new(1.0, border))
    };

    egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(7)
        .inner_margin(Margin::symmetric(8, 6))
}

pub(crate) fn apply_theme(ctx: &egui::Context, dark_mode: bool) {
    ctx.set_theme(if dark_mode {
        egui::ThemePreference::Dark
    } else {
        egui::ThemePreference::Light
    });

    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(9.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        style.spacing.menu_margin = Margin::same(8);

        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.5));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(13.5));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(13.0));
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(19.0));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(12.5));
    });

    ctx.style_mut_of(egui::Theme::Dark, |style| {
        let visuals = &mut style.visuals;
        visuals.dark_mode = true;
        visuals.panel_fill = surface_base(true);
        visuals.window_fill = surface_raised(true);
        visuals.window_stroke = Stroke::new(1.0, Color32::from_rgb(51, 65, 85));
        visuals.window_corner_radius = egui::CornerRadius::same(10);
        visuals.window_shadow = egui::epaint::Shadow {
            offset: [0, 10],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(120),
        };
        visuals.window_highlight_topmost = true;
        visuals.menu_corner_radius = egui::CornerRadius::same(8);
        visuals.popup_shadow = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 22,
            spread: 0,
            color: Color32::from_black_alpha(125),
        };
        visuals.extreme_bg_color = Color32::from_rgb(15, 17, 20);
        visuals.faint_bg_color = Color32::from_rgb(28, 32, 39);
        visuals.override_text_color = Some(Color32::from_rgb(233, 237, 244));
        visuals.weak_text_color = Some(secondary_text_color(true));
        visuals.selection.bg_fill = Color32::from_rgb(38, 75, 118);
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(238, 245, 255));
        visuals.hyperlink_color = Color32::from_rgb(110, 168, 255);
        visuals.error_fg_color = Color32::from_rgb(248, 113, 113);
        visuals.warn_fg_color = Color32::from_rgb(251, 191, 36);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(43, 48, 57);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(39, 43, 51);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(57, 64, 76));
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(53, 59, 70);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(49, 55, 65);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(74, 85, 102));
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(62, 70, 84);
        visuals.widgets.active.bg_fill = Color32::from_rgb(57, 65, 79);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(89, 103, 125));
        visuals.widgets.open.weak_bg_fill = visuals.widgets.active.weak_bg_fill;
        visuals.widgets.open.bg_fill = visuals.widgets.active.bg_fill;
        visuals.widgets.open.bg_stroke = visuals.widgets.active.bg_stroke;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(51, 65, 85));
        visuals.text_edit_bg_color = Some(Color32::from_rgb(16, 18, 22));

        visuals.table.header_fill = Color32::from_rgb(32, 36, 44);
        visuals.table.stripe_fill = Some(Color32::from_rgb(28, 32, 39));
        // La selección y el hover de la tabla se pintan con esquinas redondeadas
        // en `views.rs`; el relleno rectangular nativo queda desactivado.
        visuals.table.hovered_row_fill = Some(Color32::TRANSPARENT);
        visuals.table.selected_row_fill = Some(Color32::TRANSPARENT);
        visuals.table.row_stroke = Stroke::new(1.0, Color32::from_rgb(37, 42, 50));
        visuals.table.header_stroke = Stroke::new(1.0, Color32::from_rgb(51, 58, 70));
        visuals.table.column_stroke = Stroke::NONE;
        visuals.table.outer_stroke = Stroke::NONE;
        visuals.table.corner_radius = egui::CornerRadius::same(7);
    });

    ctx.style_mut_of(egui::Theme::Light, |style| {
        let visuals = &mut style.visuals;
        visuals.dark_mode = false;
        visuals.panel_fill = surface_base(false);
        visuals.window_fill = surface_raised(false);
        visuals.window_stroke = Stroke::new(1.0, Color32::from_rgb(203, 213, 225));
        visuals.window_corner_radius = egui::CornerRadius::same(10);
        visuals.window_shadow = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(44),
        };
        visuals.window_highlight_topmost = true;
        visuals.menu_corner_radius = egui::CornerRadius::same(8);
        visuals.popup_shadow = egui::epaint::Shadow {
            offset: [0, 6],
            blur: 20,
            spread: 0,
            color: Color32::from_black_alpha(46),
        };
        visuals.extreme_bg_color = Color32::from_rgb(255, 255, 255);
        visuals.faint_bg_color = Color32::from_rgb(242, 245, 249);
        visuals.override_text_color = Some(Color32::from_rgb(24, 31, 42));
        visuals.weak_text_color = Some(secondary_text_color(false));
        visuals.selection.bg_fill = Color32::from_rgb(214, 230, 250);
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(34, 53, 77));
        visuals.hyperlink_color = Color32::from_rgb(29, 78, 216);
        visuals.error_fg_color = Color32::from_rgb(198, 40, 40);
        visuals.warn_fg_color = Color32::from_rgb(161, 98, 7);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(242, 245, 249);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(246, 248, 251);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(223, 228, 235));
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(232, 239, 249);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(237, 243, 251);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(201, 214, 232));
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(220, 233, 249);
        visuals.widgets.active.bg_fill = Color32::from_rgb(226, 237, 250);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(180, 199, 224));
        visuals.widgets.open.weak_bg_fill = visuals.widgets.active.weak_bg_fill;
        visuals.widgets.open.bg_fill = visuals.widgets.active.bg_fill;
        visuals.widgets.open.bg_stroke = visuals.widgets.active.bg_stroke;
        visuals.widgets.noninteractive.bg_stroke =
            Stroke::new(1.0, Color32::from_rgb(203, 213, 225));
        visuals.text_edit_bg_color = Some(Color32::from_rgb(255, 255, 255));

        visuals.table.header_fill = Color32::from_rgb(242, 245, 249);
        visuals.table.stripe_fill = Some(Color32::from_rgb(246, 248, 251));
        visuals.table.hovered_row_fill = Some(Color32::TRANSPARENT);
        visuals.table.selected_row_fill = Some(Color32::TRANSPARENT);
        visuals.table.row_stroke = Stroke::new(1.0, Color32::from_rgb(235, 239, 244));
        visuals.table.header_stroke = Stroke::new(1.0, Color32::from_rgb(216, 223, 232));
        visuals.table.column_stroke = Stroke::NONE;
        visuals.table.outer_stroke = Stroke::NONE;
        visuals.table.corner_radius = egui::CornerRadius::same(7);
    });
}
