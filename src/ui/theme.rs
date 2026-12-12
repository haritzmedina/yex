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

pub(crate) fn chrome_bg(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(28, 31, 36)
    } else {
        Color32::from_rgb(238, 240, 244)
    }
}

pub(crate) fn content_bg(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(22, 24, 28)
    } else {
        Color32::from_rgb(249, 250, 252)
    }
}

pub(crate) fn text_edit_bg(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(15, 17, 20)
    } else {
        Color32::from_rgb(255, 255, 255)
    }
}

pub(crate) fn pane_frame(focused: bool, dark_mode: bool) -> egui::Frame {
    let (fill, stroke) = if dark_mode {
        (
            if focused {
                Color32::from_rgb(26, 29, 35)
            } else {
                Color32::from_rgb(21, 23, 28)
            },
            if focused {
                Stroke::new(1.5, Color32::from_rgb(74, 137, 210))
            } else {
                Stroke::new(1.0, Color32::from_rgb(44, 49, 57))
            },
        )
    } else {
        (
            if focused {
                Color32::from_rgb(252, 253, 255)
            } else {
                Color32::from_rgb(244, 246, 249)
            },
            if focused {
                Stroke::new(1.5, Color32::from_rgb(44, 112, 190))
            } else {
                Stroke::new(1.0, Color32::from_rgb(214, 219, 226))
            },
        )
    };

    egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(6)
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
        style.spacing.button_padding = Vec2::new(8.0, 4.0);
        style.spacing.interact_size.y = 24.0;
        style.spacing.menu_margin = Margin::same(8);

        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.0));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(20.0));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(13.0));
    });

    ctx.style_mut_of(egui::Theme::Dark, |style| {
        let visuals = &mut style.visuals;
        visuals.dark_mode = true;
        visuals.panel_fill = Color32::from_rgb(28, 31, 36);
        visuals.window_fill = Color32::from_rgb(32, 35, 41);
        visuals.extreme_bg_color = Color32::from_rgb(15, 17, 20);
        visuals.faint_bg_color = Color32::from_rgb(33, 36, 42);
        visuals.override_text_color = Some(Color32::from_rgb(222, 224, 228));
        visuals.selection.bg_fill = Color32::from_rgb(42, 86, 140);
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(238, 242, 248));
        visuals.hyperlink_color = Color32::from_rgb(102, 166, 255);
        visuals.error_fg_color = Color32::from_rgb(240, 110, 110);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(38, 42, 49);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 39, 45);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(50, 55, 64);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(44, 48, 56);
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(61, 67, 78);
        visuals.widgets.active.bg_fill = Color32::from_rgb(46, 51, 59);
        visuals.text_edit_bg_color = Some(Color32::from_rgb(15, 17, 20));

        visuals.table.header_fill = Color32::from_rgb(32, 35, 41);
        visuals.table.stripe_fill = Some(Color32::from_rgb(25, 28, 33));
        visuals.table.hovered_row_fill = Some(Color32::from_rgb(37, 41, 48));
        visuals.table.selected_row_fill = Some(Color32::from_rgb(40, 72, 112));
        visuals.table.row_stroke = Stroke::new(1.0, Color32::from_rgb(31, 34, 40));
        visuals.table.header_stroke = Stroke::new(1.0, Color32::from_rgb(45, 49, 57));
        visuals.table.column_stroke = Stroke::NONE;
        visuals.table.outer_stroke = Stroke::NONE;
    });

    ctx.style_mut_of(egui::Theme::Light, |style| {
        let visuals = &mut style.visuals;
        visuals.dark_mode = false;
        visuals.panel_fill = Color32::from_rgb(238, 240, 244);
        visuals.window_fill = Color32::from_rgb(250, 251, 253);
        visuals.extreme_bg_color = Color32::from_rgb(255, 255, 255);
        visuals.faint_bg_color = Color32::from_rgb(243, 245, 248);
        visuals.override_text_color = Some(Color32::from_rgb(30, 33, 39));
        visuals.selection.bg_fill = Color32::from_rgb(205, 224, 248);
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(20, 35, 55));
        visuals.hyperlink_color = Color32::from_rgb(22, 96, 190);
        visuals.error_fg_color = Color32::from_rgb(190, 40, 40);
        visuals.text_edit_bg_color = Some(Color32::from_rgb(255, 255, 255));

        visuals.table.header_fill = Color32::from_rgb(235, 238, 243);
        visuals.table.stripe_fill = Some(Color32::from_rgb(248, 249, 251));
        visuals.table.hovered_row_fill = Some(Color32::from_rgb(236, 242, 250));
        visuals.table.selected_row_fill = Some(Color32::from_rgb(205, 224, 248));
        visuals.table.row_stroke = Stroke::new(1.0, Color32::from_rgb(232, 235, 240));
        visuals.table.header_stroke = Stroke::new(1.0, Color32::from_rgb(208, 213, 221));
        visuals.table.column_stroke = Stroke::NONE;
        visuals.table.outer_stroke = Stroke::NONE;
    });
}
