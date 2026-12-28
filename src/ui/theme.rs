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

/// Color de fondo del carril de la barra de almacenamiento en la barra lateral.
pub(crate) fn drive_bar_track_fill(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(46, 52, 63)
    } else {
        Color32::from_rgb(212, 219, 230)
    }
}

/// Color de relleno de la barra de almacenamiento (acento normal o rojo crítico >= 90%).
pub(crate) fn drive_bar_fill(dark_mode: bool, critical: bool) -> Color32 {
    let palette = if dark_mode {
        &DARK_PALETTE
    } else {
        &LIGHT_PALETTE
    };
    if critical {
        palette.drive_bar_critical
    } else {
        palette.hyperlink
    }
}

struct ThemePalette {
    dark_mode: bool,
    window_stroke: Color32,
    window_shadow: egui::epaint::Shadow,
    popup_shadow: egui::epaint::Shadow,
    extreme_bg: Color32,
    faint_bg: Color32,
    override_text: Color32,
    selection_bg: Color32,
    selection_stroke: Color32,
    hyperlink: Color32,
    drive_bar_critical: Color32,
    error_fg: Color32,
    warn_fg: Color32,
    inactive_weak_bg: Color32,
    inactive_bg: Color32,
    inactive_stroke: Color32,
    hovered_weak_bg: Color32,
    hovered_bg: Color32,
    hovered_stroke: Color32,
    active_weak_bg: Color32,
    active_bg: Color32,
    active_stroke: Color32,
    noninteractive_stroke: Color32,
    text_edit_bg: Color32,
    table_header_fill: Color32,
    table_stripe_fill: Color32,
    table_row_stroke: Color32,
    table_header_stroke: Color32,
}

const DARK_PALETTE: ThemePalette = ThemePalette {
    dark_mode: true,
    window_stroke: Color32::from_rgb(51, 65, 85),
    window_shadow: egui::epaint::Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(120),
    },
    popup_shadow: egui::epaint::Shadow {
        offset: [0, 8],
        blur: 22,
        spread: 0,
        color: Color32::from_black_alpha(125),
    },
    extreme_bg: Color32::from_rgb(15, 17, 20),
    faint_bg: Color32::from_rgb(28, 32, 39),
    override_text: Color32::from_rgb(233, 237, 244),
    selection_bg: Color32::from_rgb(38, 75, 118),
    selection_stroke: Color32::from_rgb(238, 245, 255),
    hyperlink: Color32::from_rgb(110, 168, 255),
    drive_bar_critical: Color32::from_rgb(239, 68, 68),
    error_fg: Color32::from_rgb(248, 113, 113),
    warn_fg: Color32::from_rgb(251, 191, 36),
    inactive_weak_bg: Color32::from_rgb(43, 48, 57),
    inactive_bg: Color32::from_rgb(39, 43, 51),
    inactive_stroke: Color32::from_rgb(57, 64, 76),
    hovered_weak_bg: Color32::from_rgb(53, 59, 70),
    hovered_bg: Color32::from_rgb(49, 55, 65),
    hovered_stroke: Color32::from_rgb(74, 85, 102),
    active_weak_bg: Color32::from_rgb(62, 70, 84),
    active_bg: Color32::from_rgb(57, 65, 79),
    active_stroke: Color32::from_rgb(89, 103, 125),
    noninteractive_stroke: Color32::from_rgb(51, 65, 85),
    text_edit_bg: Color32::from_rgb(16, 18, 22),
    table_header_fill: Color32::from_rgb(32, 36, 44),
    table_stripe_fill: Color32::from_rgb(28, 32, 39),
    table_row_stroke: Color32::from_rgb(37, 42, 50),
    table_header_stroke: Color32::from_rgb(51, 58, 70),
};

const LIGHT_PALETTE: ThemePalette = ThemePalette {
    dark_mode: false,
    window_stroke: Color32::from_rgb(203, 213, 225),
    window_shadow: egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(44),
    },
    popup_shadow: egui::epaint::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(46),
    },
    extreme_bg: Color32::from_rgb(255, 255, 255),
    faint_bg: Color32::from_rgb(242, 245, 249),
    override_text: Color32::from_rgb(24, 31, 42),
    selection_bg: Color32::from_rgb(214, 230, 250),
    selection_stroke: Color32::from_rgb(34, 53, 77),
    hyperlink: Color32::from_rgb(29, 78, 216),
    drive_bar_critical: Color32::from_rgb(218, 38, 38),
    error_fg: Color32::from_rgb(198, 40, 40),
    warn_fg: Color32::from_rgb(161, 98, 7),
    inactive_weak_bg: Color32::from_rgb(242, 245, 249),
    inactive_bg: Color32::from_rgb(246, 248, 251),
    inactive_stroke: Color32::from_rgb(223, 228, 235),
    hovered_weak_bg: Color32::from_rgb(232, 239, 249),
    hovered_bg: Color32::from_rgb(237, 243, 251),
    hovered_stroke: Color32::from_rgb(201, 214, 232),
    active_weak_bg: Color32::from_rgb(220, 233, 249),
    active_bg: Color32::from_rgb(226, 237, 250),
    active_stroke: Color32::from_rgb(180, 199, 224),
    noninteractive_stroke: Color32::from_rgb(203, 213, 225),
    text_edit_bg: Color32::from_rgb(255, 255, 255),
    table_header_fill: Color32::from_rgb(242, 245, 249),
    table_stripe_fill: Color32::from_rgb(246, 248, 251),
    table_row_stroke: Color32::from_rgb(235, 239, 244),
    table_header_stroke: Color32::from_rgb(216, 223, 232),
};

fn configure_visuals(visuals: &mut egui::Visuals, palette: &ThemePalette) {
    visuals.dark_mode = palette.dark_mode;
    visuals.panel_fill = surface_base(palette.dark_mode);
    visuals.window_fill = surface_raised(palette.dark_mode);
    visuals.window_stroke = Stroke::new(1.0, palette.window_stroke);
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.window_shadow = palette.window_shadow;
    visuals.window_highlight_topmost = true;
    visuals.menu_corner_radius = egui::CornerRadius::same(8);
    visuals.popup_shadow = palette.popup_shadow;
    visuals.extreme_bg_color = palette.extreme_bg;
    visuals.faint_bg_color = palette.faint_bg;
    visuals.override_text_color = Some(palette.override_text);
    visuals.weak_text_color = Some(secondary_text_color(palette.dark_mode));
    visuals.selection.bg_fill = palette.selection_bg;
    visuals.selection.stroke = Stroke::new(1.0, palette.selection_stroke);
    visuals.hyperlink_color = palette.hyperlink;
    visuals.error_fg_color = palette.error_fg;
    visuals.warn_fg_color = palette.warn_fg;
    visuals.widgets.inactive.weak_bg_fill = palette.inactive_weak_bg;
    visuals.widgets.inactive.bg_fill = palette.inactive_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette.inactive_stroke);
    visuals.widgets.hovered.weak_bg_fill = palette.hovered_weak_bg;
    visuals.widgets.hovered.bg_fill = palette.hovered_bg;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, palette.hovered_stroke);
    visuals.widgets.active.weak_bg_fill = palette.active_weak_bg;
    visuals.widgets.active.bg_fill = palette.active_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, palette.active_stroke);
    visuals.widgets.open.weak_bg_fill = visuals.widgets.active.weak_bg_fill;
    visuals.widgets.open.bg_fill = visuals.widgets.active.bg_fill;
    visuals.widgets.open.bg_stroke = visuals.widgets.active.bg_stroke;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.noninteractive_stroke);
    visuals.text_edit_bg_color = Some(palette.text_edit_bg);

    visuals.table.header_fill = palette.table_header_fill;
    visuals.table.stripe_fill = Some(palette.table_stripe_fill);
    // La selección y el hover de la tabla se pintan con esquinas redondeadas
    // en `views.rs`; el relleno rectangular nativo queda desactivado.
    visuals.table.hovered_row_fill = Some(Color32::TRANSPARENT);
    visuals.table.selected_row_fill = Some(Color32::TRANSPARENT);
    visuals.table.row_stroke = Stroke::new(1.0, palette.table_row_stroke);
    visuals.table.header_stroke = Stroke::new(1.0, palette.table_header_stroke);
    visuals.table.column_stroke = Stroke::NONE;
    visuals.table.outer_stroke = Stroke::NONE;
    visuals.table.corner_radius = egui::CornerRadius::same(7);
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
        style.spacing.menu_margin = Margin::same(6);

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
        configure_visuals(&mut style.visuals, &DARK_PALETTE);
    });

    ctx.style_mut_of(egui::Theme::Light, |style| {
        configure_visuals(&mut style.visuals, &LIGHT_PALETTE);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_dark_respects_mode_and_system_fallback() {
        assert!(effective_dark(ThemeMode::Dark, false));
        assert!(!effective_dark(ThemeMode::Light, true));
        assert!(effective_dark(ThemeMode::System, true));
        assert!(!effective_dark(ThemeMode::System, false));
    }

    #[test]
    fn apply_theme_configures_both_dark_and_light_palettes() {
        let ctx = egui::Context::default();
        apply_theme(&ctx, true);

        let dark_style = ctx.style_of(egui::Theme::Dark);
        assert!(dark_style.visuals.dark_mode);
        assert_eq!(dark_style.visuals.panel_fill, surface_base(true));
        assert_eq!(dark_style.visuals.window_fill, surface_raised(true));

        let light_style = ctx.style_of(egui::Theme::Light);
        assert!(!light_style.visuals.dark_mode);
        assert_eq!(light_style.visuals.panel_fill, surface_base(false));
        assert_eq!(light_style.visuals.window_fill, surface_raised(false));
    }

    #[test]
    fn drive_bar_fill_uses_distinct_red_for_critical_in_dark_and_light_modes() {
        for dark_mode in [true, false] {
            let normal = drive_bar_fill(dark_mode, false);
            let critical = drive_bar_fill(dark_mode, true);
            assert_ne!(normal, critical);
            assert!(
                critical.r() > critical.g() && critical.r() > critical.b(),
                "critical fill should be red in dark_mode={dark_mode}: {critical:?}"
            );
        }
    }
}
