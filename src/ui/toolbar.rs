//! Barra superior, pestañas y controles de navegación.

use std::env;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Color32, CursorIcon, Key, Layout, Margin, Sense, Stroke, TextStyle, Vec2,
};

use crate::app::YexApp;
use crate::config::ViewMode;
use crate::i18n::Lang;
use crate::native_dnd::{DropTargetKind, ResolvedDropEffect};
use crate::network;
use crate::state::tab::TabLocation;
use crate::ui::icons::{
    LinkIcon, ToolbarIcon, icon_button, paint_breadcrumb_separator, paint_link_icon,
    settings_button,
};
use crate::ui::theme::{border_color, surface_base, surface_raised, text_edit_bg};
use crate::ui::views::{paint_drop_target, register_drop_zone};

const FILTER_WIDTH: f32 = 240.0;
const TITLEBAR_HEIGHT: f32 = 38.0;
const TITLEBAR_TOP_PAD: f32 = 6.0;
const TAB_HEIGHT: f32 = TITLEBAR_HEIGHT - TITLEBAR_TOP_PAD;
const LEFT_DRAG_WIDTH: f32 = 46.0;
const APP_ICON_SIZE: f32 = 20.0;
const WINDOW_BTN_WIDTH: f32 = 46.0;
const RIGHT_CONTROLS_WIDTH: f32 = WINDOW_BTN_WIDTH * 3.0;
const NEW_TAB_BTN_SIZE: f32 = 28.0;
const TAB_GAP: f32 = 2.0;
const TAB_MAX_WIDTH: f32 = 210.0;
const TAB_MIN_WIDTH: f32 = 92.0;
const TOP_RESIZE_BORDER: f32 = 5.0;
const TOOLBAR_CONTROL_HEIGHT: f32 = 28.0;
const INPUT_CORNER_RADIUS: u8 = 6;
const CLOSE_BTN_HOVER_BG: Color32 = Color32::from_rgb(0xC4, 0x2B, 0x1C);
const CLOSE_BTN_ACTIVE_BG: Color32 = Color32::from_rgb(0xB2, 0x24, 0x17);

#[derive(Debug)]
pub(crate) enum ToolbarAction {
    Back,
    Forward,
    Up,
    Reload,
    Navigate(PathBuf),
    SubmitAddress(PathBuf),
    NavigateArchive(PathBuf, String),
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
        let drop_target_state = self.drop_target_state.clone();
        let dnd_hover = self.dnd_hover_snapshot.clone();

        let active_tab_id = self.active().id;
        let active_changed = ui.data_mut(|data| {
            let id = egui::Id::unique("yex_titlebar_active_tab");
            let previous = data.get_temp::<u64>(id);
            data.insert_temp(id, active_tab_id);
            previous != Some(active_tab_id)
        });

        let mut window_minimize = false;
        let mut window_toggle_max = false;
        let mut window_close = false;
        let maximized = crate::win_frame::is_maximized(self.window_hwnd);
        let window_focused = ui
            .ctx()
            .input(|input| input.viewport().focused.unwrap_or(true));
        let overlay_open = self.overlay_open() || egui::Popup::is_any_open(ui.ctx());

        egui::Panel::top("yex_top")
            .frame(egui::Frame::NONE.fill(base).inner_margin(Margin::ZERO))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

                // --- Fila superior unificada: barra de título + pestañas + controles de ventana ---
                let (strip_rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), TITLEBAR_HEIGHT),
                    Sense::hover(),
                );
                ui.painter()
                    .rect_filled(strip_rect, egui::CornerRadius::ZERO, base);

                let left_rect = egui::Rect::from_min_size(
                    strip_rect.min,
                    Vec2::new(LEFT_DRAG_WIDTH.min(strip_rect.width()), TITLEBAR_HEIGHT),
                );
                let right_width = RIGHT_CONTROLS_WIDTH.min((strip_rect.width() - left_rect.width()).max(0.0));
                let right_rect = egui::Rect::from_min_size(
                    egui::pos2(strip_rect.right() - right_width, strip_rect.top()),
                    Vec2::new(right_width, TITLEBAR_HEIGHT),
                );
                let center_rect = egui::Rect::from_min_max(
                    egui::pos2(left_rect.right(), strip_rect.top()),
                    egui::pos2(right_rect.left(), strip_rect.bottom()),
                );

                // 1. Zona izquierda fija de arrastre: solo icono de yex centrado, sin texto.
                if let Some(icon) = &self.app_icon {
                    let icon_rect = egui::Rect::from_center_size(
                        left_rect.center(),
                        Vec2::splat(APP_ICON_SIZE),
                    );
                    ui.painter().image(
                        icon.id(),
                        icon_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }

                // 2. Zona central: pestañas con compresión proporcional + scroll + botón `+`.
                let mut active_tab_rect: Option<egui::Rect> = None;
                let tab_count = self.tabs.len().max(1);
                let new_tab_reserve = NEW_TAB_BTN_SIZE + 12.0;
                let max_tabs_width = (center_rect.width() - new_tab_reserve).max(0.0);
                let total_gaps = TAB_GAP * tab_count.saturating_sub(1) as f32;
                let tab_min = if center_rect.width() < 260.0 {
                    60.0
                } else {
                    TAB_MIN_WIDTH
                };
                let tab_width = ((max_tabs_width - total_gaps) / tab_count as f32)
                    .clamp(tab_min.min(max_tabs_width.max(1.0)), TAB_MAX_WIDTH);
                let total_tabs_content_width = tab_width * tab_count as f32 + total_gaps;
                let tabs_viewport_width = total_tabs_content_width.min(max_tabs_width);

                let tabs_rect = egui::Rect::from_min_size(
                    egui::pos2(center_rect.left(), center_rect.top() + TITLEBAR_TOP_PAD),
                    Vec2::new(tabs_viewport_width, TAB_HEIGHT),
                );

                if tabs_rect.width() > 4.0 {
                    let mut tabs_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(tabs_rect)
                            .layout(Layout::left_to_right(Align::BOTTOM)),
                    );
                    tabs_ui.set_clip_rect(tabs_rect);
                    egui::ScrollArea::horizontal()
                        .id_salt("yex_tabs")
                        .max_width(tabs_rect.width())
                        .max_height(TAB_HEIGHT)
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                        )
                        .auto_shrink([false, true])
                        .show(&mut tabs_ui, |ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(TAB_GAP, 0.0);
                            let total_tabs = self.tabs.len();
                            for (index, tab) in self.tabs.iter().enumerate() {
                                let is_active = index == self.active_tab;
                                let next_is_active = index + 1 == self.active_tab;
                                let show_divider = !is_active
                                    && !next_is_active
                                    && index + 1 < total_tabs;
                                let title = display_tab_title(tab, lang);
                                let tooltip = match &tab.location {
                                    TabLocation::Path(path) => {
                                        let display = display_path(path);
                                        if is_active {
                                            lang.tab_tooltip_active(&display)
                                        } else {
                                            display.display().to_string()
                                        }
                                    }
                                    TabLocation::RecycleBin => s.trash_title.to_owned(),
                                    TabLocation::Archive {
                                        archive_path,
                                        inner_path,
                                    } => {
                                        let archive = display_path(archive_path);
                                        if inner_path.is_empty() {
                                            archive.display().to_string()
                                        } else {
                                            format!("{}\\{}", archive.display(), inner_path.replace('/', "\\"))
                                        }
                                    }
                                };

                                let (tab_rect, response, close_response) = tab_chip(
                                    ui,
                                    tab.id,
                                    &title,
                                    tab_width,
                                    is_active,
                                    show_divider,
                                    &tooltip,
                                    lang,
                                );
                                let tab_drop_rect = tab_rect.intersect(tabs_rect);
                                register_drop_zone(
                                    &drop_target_state,
                                    tab_drop_rect,
                                    DropTargetKind::Tab { index, is_active },
                                );
                                if matches!(
                                    &dnd_hover.hovered_kind,
                                    Some(DropTargetKind::Tab {
                                        index: hovered_index,
                                        is_active: false,
                                    }) if *hovered_index == index
                                ) {
                                    paint_drop_target(ui.painter(), tab_drop_rect);
                                }
                                if is_active {
                                    if active_changed && !tabs_rect.contains_rect(tab_rect) {
                                        response.scroll_to_me(Some(Align::Center));
                                    }
                                    let clipped = tab_rect.intersect(tabs_rect);
                                    if clipped.width() > 2.0 {
                                        active_tab_rect = Some(clipped);
                                    }
                                }

                                if close_response.clicked() {
                                    close_tab = Some(index);
                                } else {
                                    if response.clicked() {
                                        activate_tab = Some(index);
                                    }
                                    if response.middle_clicked() {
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
                                        tab_menu_action = Some((TabMenuAction::Close, index));
                                        ui.close();
                                    }
                                });
                            }
                        });
                }

                // Botón `+` inmediatamente a la derecha de la última pestaña visible.
                let plus_left = tabs_rect.right() + 4.0;
                let mut interactive_tabs_end = tabs_rect.right();
                if plus_left + NEW_TAB_BTN_SIZE <= center_rect.right() {
                    let plus_rect = egui::Rect::from_min_size(
                        egui::pos2(
                            plus_left,
                            center_rect.top()
                                + TITLEBAR_TOP_PAD
                                + (TAB_HEIGHT - NEW_TAB_BTN_SIZE) * 0.5,
                        ),
                        Vec2::splat(NEW_TAB_BTN_SIZE),
                    );
                    let mut plus_ui = ui.new_child(egui::UiBuilder::new().max_rect(plus_rect));
                    if new_tab_button(&mut plus_ui, lang).clicked() {
                        create_tab = true;
                    }
                    interactive_tabs_end = plus_rect.right();
                }

                // 3. Zona derecha: botones de ventana estilo Windows 11 (Minimizar, Maximizar/Restaurar, Cerrar).
                if right_rect.width() >= WINDOW_BTN_WIDTH * 3.0 - 0.5 {
                    let mut controls_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(right_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    controls_ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if window_control_button(
                        &mut controls_ui,
                        WindowControlKind::Minimize,
                        s.window_minimize,
                        dark_mode,
                        window_focused,
                    )
                    .clicked()
                    {
                        window_minimize = true;
                    }
                    let max_kind = if maximized {
                        WindowControlKind::Restore
                    } else {
                        WindowControlKind::Maximize
                    };
                    let max_tooltip = if maximized {
                        s.window_restore
                    } else {
                        s.window_maximize
                    };
                    if window_control_button(
                        &mut controls_ui,
                        max_kind,
                        max_tooltip,
                        dark_mode,
                        window_focused,
                    )
                    .clicked()
                    {
                        window_toggle_max = true;
                    }
                    if window_control_button(
                        &mut controls_ui,
                        WindowControlKind::Close,
                        s.window_close,
                        dark_mode,
                        window_focused,
                    )
                    .clicked()
                    {
                        window_close = true;
                    }
                }

                // Actualiza las zonas de hit-test nativo Win32 (arrastre en zona izquierda y espacio libre).
                if let Some(hit_test) = &self.titlebar_hit_test {
                    hit_test.update(crate::win_frame::TitlebarMetrics {
                        pixels_per_point: ui.ctx().pixels_per_point(),
                        titlebar_height: TITLEBAR_HEIGHT,
                        left_drag_end: left_rect.right() - strip_rect.left(),
                        tabs_end: interactive_tabs_end - strip_rect.left(),
                        right_controls_start: right_rect.left() - strip_rect.left(),
                        top_resize: TOP_RESIZE_BORDER,
                        overlay_open,
                    });
                }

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
                                let is_archive = tab.is_archive();
                                let can_back = tab.can_go_back();
                                let can_forward = tab.can_go_forward();
                                let can_up = match &tab.location {
                                    TabLocation::Path(path) => {
                                        network::parent_path(path).is_some()
                                    }
                                    TabLocation::RecycleBin => false,
                                    TabLocation::Archive {
                                        archive_path,
                                        inner_path,
                                    } => {
                                        !inner_path.is_empty()
                                            || network::parent_path(archive_path).is_some()
                                    }
                                };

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

                                // 4 botones a la derecha (28 px c/u) + espacios + caja de filtro adaptable
                                let avail_after_nav = ui.available_width();
                                let right_buttons_w = 4.0 * 28.0 + 5.0 * 6.0;
                                let show_filter = avail_after_nav >= right_buttons_w + 150.0;
                                let filter_width = if !show_filter {
                                    0.0
                                } else if avail_after_nav < 380.0 {
                                    (avail_after_nav * 0.28).clamp(72.0, 110.0)
                                } else if avail_after_nav < 540.0 {
                                    (avail_after_nav * 0.30).clamp(100.0, 170.0)
                                } else {
                                    FILTER_WIDTH
                                };
                                let right_reserved = filter_width + right_buttons_w;
                                let path_width = (avail_after_nav - right_reserved).max(48.0);

                                if tab.path_edit_mode {
                                    let mapped_input = display_path(Path::new(&tab.path_input));
                                    if mapped_input.as_path() != Path::new(&tab.path_input) {
                                        tab.path_input = mapped_input.display().to_string();
                                    }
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
                                                    .align(egui::Align2::LEFT_CENTER)
                                                    .margin(Margin::ZERO)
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
                                            toolbar_action = Some(ToolbarAction::SubmitAddress(
                                                real_input_path(path),
                                            ));
                                        }
                                        tab.path_edit_mode = false;
                                        tab.path_input =
                                            display_location_input(&tab.location);
                                    } else if escape_pressed && path_response.has_focus() {
                                        tab.path_edit_mode = false;
                                        tab.path_input =
                                            display_location_input(&tab.location);
                                        path_response.surrender_focus();
                                    } else if path_response.lost_focus() {
                                        tab.path_edit_mode = false;
                                        tab.path_input =
                                            display_location_input(&tab.location);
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
                                                register_drop_zone(
                                                    &drop_target_state,
                                                    response.rect,
                                                    DropTargetKind::Breadcrumb(path.clone()),
                                                );
                                                if dnd_hover.effect
                                                    != ResolvedDropEffect::None
                                                    && matches!(
                                                        &dnd_hover.hovered_kind,
                                                        Some(DropTargetKind::Breadcrumb(
                                                            hovered
                                                        )) if hovered == path
                                                    )
                                                {
                                                    paint_drop_target(
                                                        child.painter(),
                                                        response.rect,
                                                    );
                                                }
                                                if response.clicked() {
                                                    segment_clicked = true;
                                                    toolbar_action = Some(ToolbarAction::Navigate(
                                                        path.clone(),
                                                    ));
                                                }
                                                response.on_hover_text(display_path(path).display().to_string());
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
                                        TabLocation::Archive {
                                            archive_path,
                                            inner_path,
                                        } => {
                                            let real_segments = breadcrumb_segments(archive_path);
                                            let last_real_idx = real_segments.len().saturating_sub(1);
                                            for (index, (label, path)) in
                                                real_segments.iter().enumerate()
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
                                                if index != last_real_idx {
                                                    register_drop_zone(
                                                        &drop_target_state,
                                                        response.rect,
                                                        DropTargetKind::Breadcrumb(path.clone()),
                                                    );
                                                    if dnd_hover.effect
                                                        != ResolvedDropEffect::None
                                                        && matches!(
                                                            &dnd_hover.hovered_kind,
                                                            Some(DropTargetKind::Breadcrumb(
                                                                hovered
                                                            )) if hovered == path
                                                        )
                                                    {
                                                        paint_drop_target(
                                                            child.painter(),
                                                            response.rect,
                                                        );
                                                    }
                                                }
                                                if response.clicked() {
                                                    segment_clicked = true;
                                                    if index == last_real_idx {
                                                        toolbar_action =
                                                            Some(ToolbarAction::NavigateArchive(
                                                                archive_path.clone(),
                                                                String::new(),
                                                            ));
                                                    } else {
                                                        toolbar_action =
                                                            Some(ToolbarAction::Navigate(
                                                                path.clone(),
                                                            ));
                                                    }
                                                }
                                                response.on_hover_text(display_path(path).display().to_string());
                                            }

                                            let mut accumulated = String::new();
                                            for segment in inner_path
                                                .split('/')
                                                .filter(|seg| !seg.is_empty())
                                            {
                                                if !accumulated.is_empty() {
                                                    accumulated.push('/');
                                                }
                                                accumulated.push_str(segment);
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
                                                let response = breadcrumb_pill(&mut child, segment);
                                                let target_inner = accumulated.clone();
                                                if response.clicked() {
                                                    segment_clicked = true;
                                                    toolbar_action =
                                                        Some(ToolbarAction::NavigateArchive(
                                                            archive_path.clone(),
                                                            target_inner.clone(),
                                                        ));
                                                }
                                                response.on_hover_text(target_inner);
                                            }
                                        }
                                    }

                                    if background_response.clicked() && !segment_clicked {
                                        tab.path_edit_mode = true;
                                        tab.path_input =
                                            display_location_input(&tab.location);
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
                                        !is_recycle_bin && !is_archive,
                                        false,
                                    );
                                    if !is_recycle_bin && !is_archive {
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
                                        !is_recycle_bin && !is_archive,
                                        search_active && !is_recycle_bin && !is_archive,
                                    )
                                    .clicked()
                                    {
                                        toolbar_action = Some(ToolbarAction::ToggleSearch);
                                    }

                                    if show_filter {
                                        let filter_response = toolbar_text_field(
                                            ui,
                                            filter_width,
                                            dark_mode,
                                            border,
                                            |ui| {
                                                ui.add(
                                                    egui::TextEdit::singleline(&mut tab.filter)
                                                        .id_salt(("yex_filter", tab.id))
                                                        .frame(egui::Frame::NONE)
                                                        .font(egui::FontId::proportional(13.0))
                                                        .align(egui::Align2::LEFT_CENTER)
                                                        .margin(Margin::ZERO)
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
                                    }
                                });
                            },
                        );
                    });

                // Dibuja el separador de 1 px entre la barra de pestañas y la barra de navegación,
                // interrumpido bajo la pestaña activa para fusionarla con la barra inferior.
                let painter = ui.painter();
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

        if window_minimize {
            crate::win_frame::minimize(self.window_hwnd);
        }
        if window_toggle_max {
            crate::win_frame::toggle_maximize(self.window_hwnd);
        }
        if window_close {
            crate::win_frame::request_close(self.window_hwnd);
        }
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
                crate::fs_ops::spawn_new_window(self.ctx.clone(), self.fs_tx.clone(), path, Some(self.tabs[index].id));
            }
        }
        if let Some(index) = activate_tab
            && index < self.tabs.len()
        {
            self.active_tab = index;
        }
        if create_tab {
            self.new_tab();
        }
        if view_mode != self.config.view_mode {
            self.config.view_mode = view_mode;
            self.thumbnails.cancel_pending();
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
            .max_rect(rect.shrink2(Vec2::new(8.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.style_mut().spacing.interact_size.y = TOOLBAR_CONTROL_HEIGHT;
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
        ui.allocate_exact_size(Vec2::splat(NEW_TAB_BTN_SIZE), Sense::click());
    let hovered = response.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(
            rect.shrink(1.0),
            egui::CornerRadius::same(5),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let color = if hovered {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let cx = rect.center().x.floor() + 0.5;
    let cy = rect.center().y.floor() + 0.5;
    let half = 4.5;
    let stroke = Stroke::new(1.25, color);
    painter.line_segment([egui::pos2(cx - half, cy), egui::pos2(cx + half, cy)], stroke);
    painter.line_segment([egui::pos2(cx, cy - half), egui::pos2(cx, cy + half)], stroke);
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

#[allow(clippy::too_many_arguments)]
fn tab_chip(
    ui: &mut egui::Ui,
    tab_id: u64,
    title: &str,
    width: f32,
    active: bool,
    show_divider: bool,
    tooltip: &str,
    lang: Lang,
) -> (egui::Rect, egui::Response, egui::Response) {
    let s = lang.strings();
    let dark_mode = ui.visuals().dark_mode;
    let strong_text = ui.visuals().strong_text_color();
    let weak_text = ui.visuals().weak_text_color();
    let raised = surface_raised(dark_mode);
    let border = border_color(dark_mode);

    let (rect, tab_response) =
        ui.allocate_exact_size(Vec2::new(width, TAB_HEIGHT), Sense::click_and_drag());

    let close_size = 18.0;
    let close_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 15.0, rect.center().y),
        Vec2::splat(close_size),
    );
    let close_response = ui.interact(
        close_rect,
        ui.scope_id().with(("yex_tab_close", tab_id)),
        Sense::click(),
    );

    let close_hovered = close_response.hovered();
    let tab_hovered = tab_response.hovered() || close_hovered;

    let text_color = if active {
        strong_text
    } else if tab_hovered {
        ui.visuals().text_color()
    } else {
        weak_text
    };

    let painter = ui.painter();
    let corner_radius = egui::CornerRadius {
        nw: 7,
        ne: 7,
        sw: 0,
        se: 0,
    };

    if active {
        painter.rect_filled(rect, corner_radius, raised);
        painter.rect_stroke(
            rect,
            corner_radius,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        // Elimina el borde inferior de la pestaña activa para fusionarla con la barra de navegación.
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(rect.left() + 1.0, rect.bottom() - 2.0),
                egui::pos2(rect.right() - 1.0, rect.bottom() + 0.5),
            ),
            egui::CornerRadius::ZERO,
            raised,
        );
    } else {
        if tab_hovered {
            let hover_fill = if dark_mode {
                Color32::from_white_alpha(14)
            } else {
                Color32::from_black_alpha(12)
            };
            painter.rect_filled(
                rect.shrink2(Vec2::new(0.0, 2.5)),
                egui::CornerRadius::same(6),
                hover_fill,
            );
        }
        if show_divider && !tab_hovered {
            let sep_x = rect.right() + (TAB_GAP * 0.5);
            painter.line_segment(
                [
                    egui::pos2(sep_x, rect.center().y - 7.0),
                    egui::pos2(sep_x, rect.center().y + 7.0),
                ],
                Stroke::new(1.0, border.gamma_multiply(0.7)),
            );
        }
    }

    // Título truncado con elipsis sin invadir nunca el botón `×`.
    let label_left = rect.left() + 11.0;
    let label_right = (close_rect.left() - 4.0).max(label_left + 8.0);
    let label_width = (label_right - label_left).max(8.0);
    let mut job = egui::text::LayoutJob::single_section(
        title.to_owned(),
        egui::TextFormat {
            font_id: egui::FontId::proportional(12.5),
            color: text_color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: label_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let text_pos = egui::pos2(label_left, rect.center().y - galley.size().y * 0.5);
    painter
        .with_clip_rect(egui::Rect::from_min_max(
            egui::pos2(label_left, rect.top()),
            egui::pos2(label_right, rect.bottom()),
        ))
        .galley(text_pos, galley, text_color);

    // Botón `×` discreto.
    if close_hovered {
        let close_bg = if dark_mode {
            Color32::from_white_alpha(22)
        } else {
            Color32::from_black_alpha(18)
        };
        painter.rect_filled(close_rect, egui::CornerRadius::same(4), close_bg);
    }
    let close_tint = if close_hovered {
        strong_text
    } else if active || tab_hovered {
        text_color.gamma_multiply(0.85)
    } else {
        weak_text.gamma_multiply(0.7)
    };
    let cx = close_rect.center().x;
    let cy = close_rect.center().y;
    let half = 3.5;
    let close_stroke = Stroke::new(1.15, close_tint);
    painter.line_segment(
        [egui::pos2(cx - half, cy - half), egui::pos2(cx + half, cy + half)],
        close_stroke,
    );
    painter.line_segment(
        [egui::pos2(cx - half, cy + half), egui::pos2(cx + half, cy - half)],
        close_stroke,
    );

    close_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, s.tab_close));
    let close_response = close_response.on_hover_text(s.tab_close_tooltip);
    let tab_response = tab_response.on_hover_text(tooltip);

    (rect, tab_response, close_response)
}

#[derive(Clone, Copy)]
enum WindowControlKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn window_control_button(
    ui: &mut egui::Ui,
    kind: WindowControlKind,
    tooltip: &str,
    dark_mode: bool,
    window_focused: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(WINDOW_BTN_WIDTH, TITLEBAR_HEIGHT), Sense::click());
    let hovered = response.hovered();
    let active = response.is_pointer_button_down_on();
    let painter = ui.painter();

    let (bg, fg) = match kind {
        WindowControlKind::Close => {
            if active {
                (Some(CLOSE_BTN_ACTIVE_BG), Color32::WHITE)
            } else if hovered {
                (Some(CLOSE_BTN_HOVER_BG), Color32::WHITE)
            } else {
                let base_fg = if window_focused {
                    ui.visuals().text_color()
                } else {
                    ui.visuals().weak_text_color()
                };
                (None, base_fg)
            }
        }
        WindowControlKind::Minimize | WindowControlKind::Maximize | WindowControlKind::Restore => {
            let bg = if active {
                Some(if dark_mode {
                    Color32::from_white_alpha(12)
                } else {
                    Color32::from_black_alpha(24)
                })
            } else if hovered {
                Some(if dark_mode {
                    Color32::from_white_alpha(20)
                } else {
                    Color32::from_black_alpha(14)
                })
            } else {
                None
            };
            let fg = if hovered || active {
                ui.visuals().strong_text_color()
            } else if window_focused {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            (bg, fg)
        }
    };

    if let Some(fill) = bg {
        painter.rect_filled(rect, egui::CornerRadius::ZERO, fill);
    }

    let stroke = Stroke::new(1.0, fg);
    let cx = rect.center().x.floor() + 0.5;
    let cy = rect.center().y.floor() + 0.5;

    match kind {
        WindowControlKind::Minimize => {
            painter.line_segment(
                [egui::pos2(cx - 5.0, cy), egui::pos2(cx + 5.0, cy)],
                stroke,
            );
        }
        WindowControlKind::Maximize => {
            let box_rect = egui::Rect::from_min_max(
                egui::pos2(cx - 5.0, cy - 5.0),
                egui::pos2(cx + 5.0, cy + 5.0),
            );
            painter.rect_stroke(
                box_rect,
                egui::CornerRadius::ZERO,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        WindowControlKind::Restore => {
            // Cuadrado frontal (8x8) + aristas superior y derecha del cuadrado trasero (+2, -2).
            let front = egui::Rect::from_min_max(
                egui::pos2(cx - 5.0, cy - 3.0),
                egui::pos2(cx + 3.0, cy + 5.0),
            );
            painter.rect_stroke(
                front,
                egui::CornerRadius::ZERO,
                stroke,
                egui::StrokeKind::Middle,
            );
            let back_top_y = cy - 5.0;
            let back_right_x = cx + 5.0;
            painter.line_segment(
                [
                    egui::pos2(front.left() + 2.0, front.top()),
                    egui::pos2(front.left() + 2.0, back_top_y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(front.left() + 2.0, back_top_y),
                    egui::pos2(back_right_x, back_top_y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(back_right_x, back_top_y),
                    egui::pos2(back_right_x, front.bottom() - 2.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(back_right_x, front.bottom() - 2.0),
                    egui::pos2(front.right(), front.bottom() - 2.0),
                ],
                stroke,
            );
        }
        WindowControlKind::Close => {
            painter.line_segment(
                [egui::pos2(cx - 5.0, cy - 5.0), egui::pos2(cx + 5.0, cy + 5.0)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(cx - 5.0, cy + 5.0), egui::pos2(cx + 5.0, cy - 5.0)],
                stroke,
            );
        }
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tooltip));
    response.on_hover_text(tooltip)
}

fn display_path(path: &Path) -> PathBuf {
    #[cfg(feature = "hidden-qa")]
    {
        crate::hidden_qa::remap_display_path(path)
    }
    #[cfg(not(feature = "hidden-qa"))]
    {
        path.to_path_buf()
    }
}

fn real_input_path(path: PathBuf) -> PathBuf {
    #[cfg(feature = "hidden-qa")]
    {
        crate::hidden_qa::remap_input_path(&path)
    }
    #[cfg(not(feature = "hidden-qa"))]
    {
        path
    }
}

fn display_location_input(location: &TabLocation) -> String {
    match location {
        TabLocation::Path(path) => display_path(path).display().to_string(),
        TabLocation::RecycleBin => String::new(),
        TabLocation::Archive {
            archive_path,
            inner_path,
        } => {
            let archive = display_path(archive_path);
            if inner_path.is_empty() {
                archive.display().to_string()
            } else {
                format!("{}\\{}", archive.display(), inner_path.replace('/', "\\"))
            }
        }
    }
}

fn display_tab_title(tab: &crate::state::tab::Tab, lang: Lang) -> String {
    if let TabLocation::Path(path) = &tab.location {
        let display = display_path(path);
        if display.as_path() != path.as_path() {
            let raw = display
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| display.display().to_string());
            const MAX_CHARS: usize = 28;
            return if raw.chars().count() <= MAX_CHARS {
                raw
            } else {
                let mut title: String = raw.chars().take(MAX_CHARS - 1).collect();
                title.push('…');
                title
            };
        }
    }
    tab.title(lang)
}

fn breadcrumb_segments(path: &Path) -> Vec<(String, PathBuf)> {
    let real = breadcrumb_segments_raw(path);
    if let Some(visual) = remapped_breadcrumb_segments(path, &real) {
        return visual;
    }
    real
}

fn remapped_breadcrumb_segments(
    path: &Path,
    real: &[(String, PathBuf)],
) -> Option<Vec<(String, PathBuf)>> {
    #[cfg(feature = "hidden-qa")]
    {
        let visual_path = crate::hidden_qa::remap_display_path(path);
        if visual_path.as_path() == path {
            return None;
        }
        let visual = breadcrumb_segments_raw(&visual_path);
        if visual.is_empty() {
            return None;
        }
        let anchor = real
            .iter()
            .map(|(_, prefix)| prefix)
            .find(|prefix| {
                crate::hidden_qa::remap_display_path(prefix).as_path() != prefix.as_path()
            })
            .cloned()
            .or_else(|| real.last().map(|(_, prefix)| prefix.clone()))
            .unwrap_or_else(|| path.to_path_buf());
        Some(
            visual
                .into_iter()
                .map(|(label, visual_prefix)| {
                    let nav = real
                        .iter()
                        .find(|(_, real_prefix)| {
                            crate::hidden_qa::remap_display_path(real_prefix) == visual_prefix
                        })
                        .map(|(_, real_prefix)| real_prefix.clone())
                        .unwrap_or_else(|| anchor.clone());
                    (label, nav)
                })
                .collect(),
        )
    }
    #[cfg(not(feature = "hidden-qa"))]
    {
        let _ = (path, real);
        None
    }
}

fn breadcrumb_segments_raw(path: &Path) -> Vec<(String, PathBuf)> {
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
    let trimmed = input.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    let trimmed = unquoted.trim();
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
    fn address_input_trims_spaces_and_outer_quotes() {
        assert_eq!(
            resolve_input_path(r#"  "E:\ruta\archivo.md"  "#, Path::new(r"C:\Users")),
            Some(PathBuf::from(r"E:\ruta\archivo.md"))
        );
        assert_eq!(
            resolve_input_path(r#"  "  E:\ruta\archivo.md  "  "#, Path::new(r"C:\Users")),
            Some(PathBuf::from(r"E:\ruta\archivo.md"))
        );
        assert_eq!(
            resolve_input_path("  \"notas\"  ", Path::new(r"C:\Users")),
            Some(PathBuf::from(r"C:\Users\notas"))
        );
        assert_eq!(
            resolve_input_path("   \"   \"   ", Path::new(r"C:\Users")),
            None
        );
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
