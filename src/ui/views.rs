//! Vistas de archivos: detalles, lista, iconos y menús contextuales.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Layout, Margin, Modifiers, RichText, Sense,
    Stroke, Vec2,
};
use egui_extras::{Column, TableBuilder};

use crate::app::YexApp;
use crate::archive::ArchiveEntry;
use crate::config::{ColumnSettings, ColumnWidths, ViewMode};
use crate::fs_ops::EntryInfo;
use crate::i18n::Lang;
use crate::integrations::{self, AvailableIntegrations, IntegrationAction, TerminalShell};
use crate::native_dnd;
use crate::state::tab::{
    ArchiveAction, ArchiveSortColumn, ContextAction, Marquee, MarqueeMode, SortColumn, Tab, TabAction,
    TabUiOptions, TrashAction, TrashSortColumn, ViewLayoutMetrics,
};
use crate::thumbnails::{self, ThumbnailCache};
use crate::trash_bin::{TrashEntry, TrashSize};
use crate::ui::icons::{
    ContextMenuIcon, paint_context_menu_icon, paint_entry_icon, paint_sort_indicator,
};
use crate::ui::theme::{border_color, content_bg, surface_raised};
use crate::util::{format_optional_datetime, format_size, path_key};

const ROW_HEIGHT: f32 = 27.0;
const HEADER_HEIGHT: f32 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolvedWheelScroll {
    pub(crate) dx: f32,
    pub(crate) dy: f32,
}

/// Convierte el delta de rueda de `egui` (`raw_delta.y < 0` = rueda hacia abajo,
/// `raw_delta.y > 0` = rueda hacia arriba; `raw_delta.x < 0` = scroll derecha)
/// en desplazamiento de offset `(dx, dy)` donde `dx > 0` aumenta `scroll_x` (derecha)
/// y `dy > 0` aumenta `scroll_y` (abajo).
pub(crate) fn resolve_wheel_scroll_delta(
    view_mode: ViewMode,
    raw_delta: egui::Vec2,
    ctrl: bool,
    shift: bool,
) -> ResolvedWheelScroll {
    if ctrl {
        return ResolvedWheelScroll { dx: 0.0, dy: 0.0 };
    }

    let has_x = raw_delta.x.abs() > 0.0;
    let has_y = raw_delta.y.abs() > 0.0;

    match view_mode {
        ViewMode::List => {
            let dx = if has_x {
                -raw_delta.x
            } else if has_y {
                -raw_delta.y
            } else {
                0.0
            };
            ResolvedWheelScroll { dx, dy: 0.0 }
        }
        ViewMode::Details => {
            if shift {
                let dx = if has_x {
                    -raw_delta.x
                } else if has_y {
                    -raw_delta.y
                } else {
                    0.0
                };
                ResolvedWheelScroll { dx, dy: 0.0 }
            } else if has_x {
                ResolvedWheelScroll {
                    dx: -raw_delta.x,
                    dy: if has_y { -raw_delta.y } else { 0.0 },
                }
            } else {
                ResolvedWheelScroll {
                    dx: 0.0,
                    dy: if has_y { -raw_delta.y } else { 0.0 },
                }
            }
        }
        ViewMode::SmallIcons | ViewMode::LargeIcons | ViewMode::GiantIcons => ResolvedWheelScroll {
            dx: 0.0,
            dy: if has_y { -raw_delta.y } else { 0.0 },
        },
    }
}

fn clamp_scroll_offset(
    current_offset: f32,
    delta: f32,
    total_content_extent: f32,
    viewport_extent: f32,
) -> f32 {
    let max_offset = (total_content_extent - viewport_extent).max(0.0);
    (current_offset + delta).clamp(0.0, max_offset)
}

/// Devuelve el desplazamiento mínimo en un eje para que `[item_start, item_end]`
/// quede completamente visible dentro del viewport, sin mover el scroll si ya
/// lo está y con clamp estricto al rango válido del contenido.
pub(crate) fn ensure_visible_offset(
    current_offset: f32,
    viewport_extent: f32,
    total_content_extent: f32,
    item_start: f32,
    item_end: f32,
) -> f32 {
    let max_offset = (total_content_extent - viewport_extent).max(0.0);
    let current = current_offset.clamp(0.0, max_offset);
    if viewport_extent <= 0.0 || max_offset <= 0.0 {
        return 0.0;
    }
    if item_start >= current && item_end <= current + viewport_extent {
        return current;
    }
    if item_start < current {
        item_start.clamp(0.0, max_offset)
    } else {
        (item_end - viewport_extent).clamp(0.0, max_offset)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MarqueeViewport {
    pub(crate) viewport_rect: egui::Rect,
    pub(crate) scroll_offset: egui::Vec2,
    pub(crate) content_size: egui::Vec2,
    pub(crate) horizontal: bool,
}

const MARQUEE_EDGE_ZONE: f32 = 28.0;
const MARQUEE_MIN_SCROLL_SPEED: f32 = 180.0;
const MARQUEE_MAX_SCROLL_SPEED: f32 = 640.0;

struct MarqueeFrame {
    selection_rect_content: egui::Rect,
    release: bool,
}

pub(crate) fn screen_to_content(
    pos: egui::Pos2,
    viewport_origin: egui::Pos2,
    scroll_offset: egui::Vec2,
) -> egui::Pos2 {
    egui::pos2(
        pos.x - viewport_origin.x + scroll_offset.x,
        pos.y - viewport_origin.y + scroll_offset.y,
    )
}

pub(crate) fn content_to_screen(
    pos: egui::Pos2,
    viewport_origin: egui::Pos2,
    scroll_offset: egui::Vec2,
) -> egui::Pos2 {
    egui::pos2(
        viewport_origin.x + pos.x - scroll_offset.x,
        viewport_origin.y + pos.y - scroll_offset.y,
    )
}

pub(crate) fn compute_marquee_autoscroll(
    pointer_pos: egui::Pos2,
    viewport: egui::Rect,
    current_scroll: egui::Vec2,
    content_size: egui::Vec2,
    horizontal: bool,
    dt: f32,
) -> Option<egui::Vec2> {
    let dt = dt.clamp(0.0, 0.05);
    let max_scroll = (content_size - viewport.size()).max(egui::Vec2::ZERO);
    let (axis_pos, viewport_min, viewport_max) = if horizontal {
        (pointer_pos.x, viewport.left(), viewport.right())
    } else {
        (pointer_pos.y, viewport.top(), viewport.bottom())
    };

    let direction = if axis_pos < viewport_min + MARQUEE_EDGE_ZONE {
        let distance = (viewport_min + MARQUEE_EDGE_ZONE) - axis_pos;
        -(distance / MARQUEE_EDGE_ZONE).clamp(0.0, 1.0)
    } else if axis_pos > viewport_max - MARQUEE_EDGE_ZONE {
        let distance = axis_pos - (viewport_max - MARQUEE_EDGE_ZONE);
        (distance / MARQUEE_EDGE_ZONE).clamp(0.0, 1.0)
    } else {
        return None;
    };

    if direction == 0.0 || dt <= 0.0 {
        return None;
    }

    let speed = MARQUEE_MIN_SCROLL_SPEED
        + (MARQUEE_MAX_SCROLL_SPEED - MARQUEE_MIN_SCROLL_SPEED) * direction.abs();
    let delta = direction.signum() * speed * dt;
    let mut next = current_scroll;
    if horizontal {
        next.x = (current_scroll.x + delta).clamp(0.0, max_scroll.x);
    } else {
        next.y = (current_scroll.y + delta).clamp(0.0, max_scroll.y);
    }
    (next != current_scroll).then_some(next)
}

#[derive(Clone, Debug)]
pub(crate) struct NativeDragCandidate {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) press_origin: egui::Pos2,
}

pub(crate) struct NativeDndUi<'a> {
    pub(crate) drop_target_state: &'a Arc<Mutex<native_dnd::DropTargetState>>,
    pub(crate) dnd_hover: &'a native_dnd::DragHoverSnapshot,
    pub(crate) native_drag_candidate: &'a mut Option<NativeDragCandidate>,
    pub(crate) pending_native_drag: &'a mut Option<Vec<PathBuf>>,
}

pub(crate) fn register_drop_zone(
    state: &Arc<Mutex<native_dnd::DropTargetState>>,
    rect: egui::Rect,
    kind: native_dnd::DropTargetKind,
) {
    let mut guard = match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.register_zone(rect, kind);
}

fn begin_drag_candidate(
    ui: &egui::Ui,
    response: &egui::Response,
    entry_path: &Path,
    selected: &HashSet<PathBuf>,
    row_is_selected: bool,
    dnd: &mut NativeDndUi<'_>,
) {
    if !response.is_pointer_button_down_on() || !ui.input(|input| input.pointer.primary_pressed()) {
        return;
    }
    let paths = if row_is_selected {
        selected.iter().cloned().collect()
    } else {
        vec![entry_path.to_path_buf()]
    };
    let press_origin = ui.input(|input| {
        input
            .pointer
            .press_origin()
            .or_else(|| input.pointer.interact_pos())
            .or_else(|| input.pointer.latest_pos())
            .unwrap_or(egui::Pos2::ZERO)
    });
    *dnd.native_drag_candidate = Some(NativeDragCandidate { paths, press_origin });
}

fn advance_drag_candidate(ui: &egui::Ui, dnd: &mut NativeDndUi<'_>) {
    let Some(press_origin) = dnd
        .native_drag_candidate
        .as_ref()
        .map(|candidate| candidate.press_origin)
    else {
        return;
    };
    if !ui.input(|input| input.pointer.primary_down()) {
        return;
    }
    let Some(pointer_pos) = ui.input(|input| {
        input
            .pointer
            .interact_pos()
            .or_else(|| input.pointer.latest_pos())
    }) else {
        return;
    };
    let delta = (pointer_pos - press_origin).abs();
    let threshold = native_dnd::system_drag_threshold_logical(ui.ctx().pixels_per_point());
    if (delta.x >= threshold.x || delta.y >= threshold.y)
        && let Some(candidate) = dnd.native_drag_candidate.take()
    {
        *dnd.pending_native_drag = Some(candidate.paths);
    }
}

fn folder_hover_matches(
    dnd_hover: &native_dnd::DragHoverSnapshot,
    path: &Path,
) -> bool {
    dnd_hover.effect != native_dnd::ResolvedDropEffect::None
        && matches!(
            &dnd_hover.hovered_kind,
            Some(native_dnd::DropTargetKind::Folder(hovered)) if hovered == path
        )
}

#[cfg(test)]
fn external_files_active(ctx: &egui::Context) -> bool {
    ctx.input(|input| !input.raw.hovered_files.is_empty())
}

#[cfg(test)]
fn external_pointer_over(ctx: &egui::Context, rect: egui::Rect) -> bool {
    ctx.input(|input| {
        input
            .pointer
            .hover_pos()
            .is_some_and(|position| rect.contains(position))
    })
}

#[cfg(test)]
fn external_drop_on_rect(ctx: &egui::Context, rect: egui::Rect) -> Option<Vec<PathBuf>> {
    let paths: Vec<PathBuf> = ctx.input(|input| {
        input
            .raw
            .dropped_files
            .iter()
            .map(|file| file.path().to_path_buf())
            .collect()
    });
    if paths.is_empty() || !external_pointer_over(ctx, rect) {
        return None;
    }
    Some(paths)
}

fn paint_entry_visual(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    entry: &EntryInfo,
    dark_mode: bool,
    thumbnails: &mut ThumbnailCache,
    large: bool,
) {
    if !entry.is_dir
        && let Some(texture) = thumbnails.file_icon(ctx, &entry.path, large)
    {
        painter.image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }

    paint_entry_icon(painter, rect, entry.is_dir, &entry.name, dark_mode);
}

fn paint_trash_entry_visual(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    entry: &TrashEntry,
    dark_mode: bool,
    thumbnails: &mut ThumbnailCache,
) {
    if !entry.is_dir
        && let Some(texture) = thumbnails.file_icon_by_name(ctx, &entry.name, false)
    {
        painter.image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }

    paint_entry_icon(painter, rect, entry.is_dir, &entry.name, dark_mode);
}

fn paint_archive_entry_visual(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    entry: &ArchiveEntry,
    dark_mode: bool,
    thumbnails: &mut ThumbnailCache,
) {
    if !entry.is_dir
        && let Some(texture) = thumbnails.file_icon_by_name(ctx, &entry.name, false)
    {
        painter.image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }

    paint_entry_icon(painter, rect, entry.is_dir, &entry.name, dark_mode);
}

pub(crate) fn paint_drop_target(painter: &egui::Painter, rect: egui::Rect) {
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(64, 132, 235, 38),
    );
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(4),
        Stroke::new(1.5, Color32::from_rgb(74, 144, 240)),
        egui::StrokeKind::Inside,
    );
}

const CTX_MENU_WIDTH: f32 = 258.0;
const CTX_ROW_HEIGHT: f32 = 27.0;
const CTX_ICON_COL_WIDTH: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuickBarAction {
    Cut,
    Copy,
    Paste,
    Rename,
    Delete { permanent: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryMenuItem {
    Open,
    OpenNewTab,
    OpenNewWindow,
    OpenInExplorer,
    TogglePin,
    CopyPath,
    SevenZip,
    Terminal,
    NotepadPlusPlus,
    VsCode,
    Vlc,
    Defender,
    Properties,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderMenuItem {
    Open,
    OpenNewTab,
    OpenNewWindow,
    OpenInExplorer,
    NewFolder,
    NewNotepadFile,
    Refresh,
    TogglePin,
    CopyPath,
    Terminal,
    VsCode,
    Properties,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuGroups<T> {
    pub(crate) primary: Vec<T>,
    pub(crate) tools: Vec<T>,
    pub(crate) footer: Vec<T>,
}

fn entry_menu_spec(
    selection: &[&EntryInfo],
    integrations: &AvailableIntegrations,
) -> MenuGroups<EntryMenuItem> {
    let entry = selection[0];
    let single_selection = selection.len() == 1;
    let mut primary = Vec::new();
    if single_selection {
        primary.push(EntryMenuItem::Open);
        if entry.is_dir {
            primary.push(EntryMenuItem::OpenNewTab);
            primary.push(EntryMenuItem::OpenNewWindow);
            primary.push(EntryMenuItem::OpenInExplorer);
            primary.push(EntryMenuItem::TogglePin);
        }
    }
    primary.push(EntryMenuItem::CopyPath);

    let mut tools = Vec::new();
    if integrations.seven_zip_g.is_some()
        || (single_selection && is_archive_entry(entry) && integrations.seven_zip_available())
    {
        tools.push(EntryMenuItem::SevenZip);
    }
    if single_selection {
        if entry.is_dir && integrations.terminal {
            tools.push(EntryMenuItem::Terminal);
        }
        if !entry.is_dir
            && !entry.is_mpeg_ts
            && integrations.effective_notepad().is_some()
            && integrations::notepad_editable(&entry.path)
        {
            tools.push(EntryMenuItem::NotepadPlusPlus);
        }
        if integrations.vscode.is_some()
            && (entry.is_dir || (!entry.is_mpeg_ts && integrations::vscode_editable(&entry.path)))
        {
            tools.push(EntryMenuItem::VsCode);
        }
        if !entry.is_dir && integrations.vlc.is_some() && integrations::is_media(&entry.path, entry.is_mpeg_ts) {
            tools.push(EntryMenuItem::Vlc);
        }
    }
    if integrations.windows_defender.is_some() {
        tools.push(EntryMenuItem::Defender);
    }

    MenuGroups {
        primary,
        tools,
        footer: vec![EntryMenuItem::Properties],
    }
}

pub(crate) fn folder_menu_spec(options: &FolderMenuOptions<'_>) -> MenuGroups<FolderMenuItem> {
    let mut primary = Vec::new();
    if options.show_open {
        primary.push(FolderMenuItem::Open);
        primary.push(FolderMenuItem::OpenNewTab);
        primary.push(FolderMenuItem::OpenNewWindow);
    }
    primary.push(FolderMenuItem::OpenInExplorer);
    primary.push(FolderMenuItem::NewFolder);
    primary.push(FolderMenuItem::NewNotepadFile);
    if options.show_refresh {
        primary.push(FolderMenuItem::Refresh);
    }
    if options.show_pin {
        primary.push(FolderMenuItem::TogglePin);
    }
    primary.push(FolderMenuItem::CopyPath);

    let mut tools = Vec::new();
    if options.integrations.terminal {
        tools.push(FolderMenuItem::Terminal);
    }
    if options.integrations.vscode.is_some() {
        tools.push(FolderMenuItem::VsCode);
    }

    MenuGroups {
        primary,
        tools,
        footer: vec![FolderMenuItem::Properties],
    }
}

fn setup_context_menu_ui(ui: &mut egui::Ui) {
    ui.set_min_width(CTX_MENU_WIDTH);
    ui.set_max_width(CTX_MENU_WIDTH + 18.0);
    ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
}

fn context_separator(ui: &mut egui::Ui) {
    let dark_mode = ui.visuals().dark_mode;
    let width = ui.available_width().max(CTX_MENU_WIDTH);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 9.0), Sense::hover());
    let y = rect.center().y.round() + 0.5;
    let color = border_color(dark_mode).gamma_multiply(if dark_mode { 0.72 } else { 0.85 });
    ui.painter().line_segment(
        [
            egui::pos2(rect.left() + 6.0, y),
            egui::pos2(rect.right() - 6.0, y),
        ],
        Stroke::new(1.0, color),
    );
}

fn context_quick_button(
    ui: &mut egui::Ui,
    icon: ContextMenuIcon,
    tooltip: &str,
    enabled: bool,
    danger_hover: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(43.0, 32.0), sense);
    let visuals = ui.visuals();
    let dark_mode = visuals.dark_mode;
    let hovered = enabled && response.hovered();

    if hovered {
        let fill = if danger_hover {
            if dark_mode {
                Color32::from_rgba_unmultiplied(239, 68, 68, 42)
            } else {
                Color32::from_rgba_unmultiplied(220, 38, 38, 28)
            }
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(6), fill);
    }

    let icon_color = if !enabled {
        visuals.weak_text_color().gamma_multiply(0.48)
    } else if hovered && danger_hover {
        if dark_mode {
            Color32::from_rgb(248, 113, 113)
        } else {
            Color32::from_rgb(200, 35, 35)
        }
    } else if hovered {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };

    let icon_rect = egui::Rect::from_center_size(rect.center(), Vec2::splat(16.0));
    paint_context_menu_icon(ui.painter(), icon_rect, icon, icon_color);

    response.on_hover_text(tooltip)
}

fn context_quick_bar(
    ui: &mut egui::Ui,
    lang: Lang,
    can_cut_copy: bool,
    can_paste: bool,
    can_rename: bool,
    can_delete: bool,
) -> Option<QuickBarAction> {
    let s = lang.strings();
    let dark_mode = ui.visuals().dark_mode;
    let mut clicked = None;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let cut_tip = format!("{} (Ctrl+X)", s.ctx_cut);
        let copy_tip = format!("{} (Ctrl+C)", s.ctx_copy);
        let paste_tip = format!("{} (Ctrl+V)", s.ctx_paste);
        let rename_tip = format!("{} (F2)", s.ctx_rename);
        let delete_tip = format!("{} ({})\n{}", s.ctx_delete, s.key_delete, s.ctx_delete_tooltip);

        if context_quick_button(ui, ContextMenuIcon::Cut, &cut_tip, can_cut_copy, false).clicked()
        {
            clicked = Some(QuickBarAction::Cut);
            ui.close();
        }
        if context_quick_button(ui, ContextMenuIcon::Copy, &copy_tip, can_cut_copy, false).clicked()
        {
            clicked = Some(QuickBarAction::Copy);
            ui.close();
        }
        if context_quick_button(ui, ContextMenuIcon::Paste, &paste_tip, can_paste, false).clicked()
        {
            clicked = Some(QuickBarAction::Paste);
            ui.close();
        }
        if context_quick_button(ui, ContextMenuIcon::Rename, &rename_tip, can_rename, false)
            .clicked()
        {
            clicked = Some(QuickBarAction::Rename);
            ui.close();
        }

        // Separador vertical sutil antes de Eliminar.
        let (sep_rect, _) = ui.allocate_exact_size(Vec2::new(7.0, 32.0), Sense::hover());
        let sep_x = sep_rect.center().x.round() + 0.5;
        let sep_color = border_color(dark_mode).gamma_multiply(if dark_mode { 0.80 } else { 0.90 });
        ui.painter().line_segment(
            [
                egui::pos2(sep_x, sep_rect.top() + 6.0),
                egui::pos2(sep_x, sep_rect.bottom() - 6.0),
            ],
            Stroke::new(1.0, sep_color),
        );

        let permanent = ui.input(|input| input.modifiers.shift);
        if context_quick_button(ui, ContextMenuIcon::Delete, &delete_tip, can_delete, true)
            .clicked()
        {
            clicked = Some(QuickBarAction::Delete { permanent });
            ui.close();
        }
    });

    clicked
}

fn context_menu_row(
    ui: &mut egui::Ui,
    icon: ContextMenuIcon,
    label: &str,
    shortcut: Option<&str>,
    bold: bool,
) -> egui::Response {
    let width = ui.available_width().max(CTX_MENU_WIDTH);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, CTX_ROW_HEIGHT), Sense::click());
    let visuals = ui.visuals();

    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(5),
            visuals.widgets.hovered.weak_bg_fill,
        );
    }

    let icon_color = if response.hovered() {
        visuals.strong_text_color()
    } else {
        visuals.text_color().gamma_multiply(0.90)
    };
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 16.0, rect.center().y),
        Vec2::splat(15.0),
    );
    paint_context_menu_icon(ui.painter(), icon_rect, icon, icon_color);

    let text_color = if bold || response.hovered() {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    let text_left = rect.left() + 8.0 + CTX_ICON_COL_WIDTH;
    let shortcut_font = FontId::proportional(11.5);
    let shortcut_width = shortcut.map_or(0.0, |text| {
        ui.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(text.to_owned(), shortcut_font.clone(), visuals.weak_text_color())
                .size()
                .x
                + 14.0
        })
    });

    let label_max_x = (rect.right() - 8.0 - shortcut_width).max(text_left + 40.0);
    let label_clip = egui::Rect::from_min_max(
        egui::pos2(text_left, rect.top()),
        egui::pos2(label_max_x, rect.bottom()),
    );
    let label_font = FontId::proportional(13.0);
    let label_painter = ui.painter().with_clip_rect(label_clip);
    label_painter.text(
        egui::pos2(text_left, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        label_font.clone(),
        text_color,
    );
    if bold {
        // Seminegrita nítida sobre la fuente proporcional sin cambiar métricas.
        label_painter.text(
            egui::pos2(text_left + 0.45, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            label_font,
            text_color,
        );
    }

    if let Some(shortcut_text) = shortcut {
        ui.painter().text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            shortcut_text,
            shortcut_font,
            visuals.weak_text_color(),
        );
    }

    if response.clicked() {
        ui.close();
    }

    response
}

fn context_menu_submenu(
    ui: &mut egui::Ui,
    icon: ContextMenuIcon,
    label: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let inner = ui.scope(|ui| {
        let style = ui.style_mut();
        style.spacing.button_padding = Vec2::new(8.0 + CTX_ICON_COL_WIDTH, 4.0);
        style.spacing.interact_size.y = CTX_ROW_HEIGHT;
        style.visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        style.visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        style.visuals.widgets.open.bg_stroke = Stroke::NONE;
        ui.menu_button(label, add_contents)
    });
    let rect = inner.inner.response.rect;
    let visuals = ui.visuals();
    let icon_color = if inner.inner.response.hovered() {
        visuals.strong_text_color()
    } else {
        visuals.text_color().gamma_multiply(0.90)
    };
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 16.0, rect.center().y),
        Vec2::splat(15.0),
    );
    paint_context_menu_icon(ui.painter(), icon_rect, icon, icon_color);
}

pub(crate) struct FolderMenuOptions<'a> {
    pub(crate) has_clipboard: bool,
    pub(crate) pinned: bool,
    pub(crate) integrations: &'a AvailableIntegrations,
    pub(crate) lang: Lang,
    pub(crate) show_open: bool,
    pub(crate) show_pin: bool,
    pub(crate) show_refresh: bool,
}

pub(crate) fn folder_context_menu(
    ui: &mut egui::Ui,
    dir: &Path,
    options: &FolderMenuOptions<'_>,
) -> Option<ContextAction> {
    setup_context_menu_ui(ui);
    let mut action = None;
    let s = options.lang.strings();
    let spec = folder_menu_spec(options);

    // Barra superior compacta: en menú vacío / carpeta, Pegar habilitado si hay portapapeles.
    if let Some(QuickBarAction::Paste) =
        context_quick_bar(ui, options.lang, false, options.has_clipboard, false, false)
    {
        action = Some(ContextAction::Paste {
            target_dir: dir.to_path_buf(),
        });
    }

    context_separator(ui);

    // Grupo 1: Apertura, creación y acceso rápido.
    for item in &spec.primary {
        match item {
            FolderMenuItem::Open => {
                if context_menu_row(ui, ContextMenuIcon::Open, s.open, Some("Enter"), true)
                    .clicked()
                {
                    action = Some(ContextAction::Open {
                        path: dir.to_path_buf(),
                        is_dir: true,
                    });
                }
            }
            FolderMenuItem::OpenNewTab => {
                if context_menu_row(
                    ui,
                    ContextMenuIcon::OpenNewTab,
                    s.open_new_tab,
                    None,
                    false,
                )
                .clicked()
                {
                    action = Some(ContextAction::OpenNewTab {
                        path: dir.to_path_buf(),
                    });
                }
            }
            FolderMenuItem::OpenNewWindow => {
                if context_menu_row(
                    ui,
                    ContextMenuIcon::OpenNewTab,
                    s.open_new_window,
                    None,
                    false,
                )
                .clicked()
                {
                    action = Some(ContextAction::OpenNewWindow {
                        path: dir.to_path_buf(),
                    });
                }
            }
            FolderMenuItem::OpenInExplorer => {
                if context_menu_row(
                    ui,
                    ContextMenuIcon::OpenNewTab,
                    s.ctx_open_in_explorer,
                    None,
                    false,
                )
                .clicked()
                {
                    action = Some(ContextAction::OpenInExplorer(dir.to_path_buf()));
                }
            }
            FolderMenuItem::NewFolder => {
                if context_menu_row(
                    ui,
                    ContextMenuIcon::NewFolder,
                    s.ctx_new_folder,
                    Some("Ctrl+Shift+N"),
                    false,
                )
                .clicked()
                {
                    action = Some(ContextAction::NewFolder {
                        parent: dir.to_path_buf(),
                    });
                }
            }
            FolderMenuItem::NewNotepadFile => {
                if context_menu_row(
                    ui,
                    ContextMenuIcon::NewFile,
                    if options.integrations.notepad_plus_plus.is_some() { s.ctx_new_notepad_file } else { s.palette_act_new_text_file },
                    None,
                    false,
                )
                .clicked()
                {
                    action = Some(ContextAction::NewNotepadFile {
                        parent: dir.to_path_buf(),
                    });
                }
            }
            FolderMenuItem::Refresh => {
                if context_menu_row(ui, ContextMenuIcon::Refresh, s.refresh, Some("F5"), false)
                    .clicked()
                {
                    action = Some(ContextAction::Refresh);
                }
            }
            FolderMenuItem::TogglePin => {
                let (icon, label) = if options.pinned {
                    (ContextMenuIcon::Unpin, s.ctx_unpin)
                } else {
                    (ContextMenuIcon::Pin, s.ctx_pin)
                };
                if context_menu_row(ui, icon, label, None, false).clicked() {
                    action = Some(ContextAction::TogglePin(dir.to_path_buf()));
                }
            }
            FolderMenuItem::CopyPath => {
                if context_menu_row(
                    ui,
                    ContextMenuIcon::CopyPath,
                    s.ctx_copy_path,
                    Some("Ctrl+Shift+C"),
                    false,
                )
                .clicked()
                {
                    action = Some(ContextAction::CopyPath(vec![dir.to_path_buf()]));
                }
            }
            FolderMenuItem::Terminal | FolderMenuItem::VsCode | FolderMenuItem::Properties => {}
        }
    }

    // Grupo 2: Herramientas externas detectadas.
    if !spec.tools.is_empty() {
        context_separator(ui);
        for item in &spec.tools {
            match item {
                FolderMenuItem::Terminal => {
                    context_menu_submenu(
                        ui,
                        ContextMenuIcon::Terminal,
                        s.ctx_open_in_terminal,
                        |ui| {
                            for (label, shell) in [
                                ("CMD", TerminalShell::Cmd),
                                ("PowerShell", TerminalShell::PowerShell),
                                (s.ctx_cmd_admin, TerminalShell::CmdAdmin),
                                (s.ctx_powershell_admin, TerminalShell::PowerShellAdmin),
                            ] {
                                if ui.button(label).clicked() {
                                    action = Some(ContextAction::Integration(
                                        IntegrationAction::Terminal {
                                            shell,
                                            dir: dir.to_path_buf(),
                                            wt_exe: options
                                                .integrations
                                                .effective_windows_terminal()
                                                .map(Path::to_path_buf),
                                        },
                                    ));
                                    ui.close();
                                }
                            }
                        },
                    );
                }
                FolderMenuItem::VsCode => {
                    if let Some(exe) = &options.integrations.vscode
                        && context_menu_row(
                            ui,
                            ContextMenuIcon::VsCode,
                            s.ctx_open_with_vscode,
                            None,
                            false,
                        )
                        .clicked()
                    {
                        action = Some(ContextAction::Integration(IntegrationAction::VsCode {
                            exe: exe.clone(),
                            target: dir.to_path_buf(),
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    let extra_folder_gdrive = options.integrations.is_in_google_drive(dir);
    let custom_ctx = integrations::CustomTargetContext {
        path: dir,
        is_dir: true,
        is_background: true,
        is_multiple: false,
    };
    let extra_folder_custom: Vec<&crate::config::CustomIntegration> = options
        .integrations
        .custom
        .iter()
        .filter(|c| c.show_in_context_menu && integrations::custom_integration_matches(c, &custom_ctx))
        .collect();
    if extra_folder_gdrive || !extra_folder_custom.is_empty() {
        if spec.tools.is_empty() {
            context_separator(ui);
        }
        if extra_folder_gdrive {
            context_menu_submenu(ui, ContextMenuIcon::Open, "Google Drive", |ui| {
                if ui.button(s.ctx_gdrive_open).clicked() {
                    action = Some(ContextAction::Integration(IntegrationAction::GoogleDrive {
                        path: dir.to_path_buf(),
                        action: integrations::GoogleDriveAction::OpenInDrive,
                    }));
                    ui.close();
                }
                if ui.button(s.ctx_gdrive_copy_link).clicked() {
                    action = Some(ContextAction::Integration(IntegrationAction::GoogleDrive {
                        path: dir.to_path_buf(),
                        action: integrations::GoogleDriveAction::CopyLink,
                    }));
                    ui.close();
                }
            });
        }
        let wt_exe = options
            .integrations
            .effective_windows_terminal()
            .map(Path::to_path_buf);
        let (standalone_custom, grouped_custom) =
            integrations::group_custom_integrations(&extra_folder_custom);
        for custom in standalone_custom {
            if context_menu_row(ui, ContextMenuIcon::Open, &custom.name, None, false).clicked() {
                action = Some(ContextAction::Integration(
                    integrations::build_custom_action(custom, dir, true, wt_exe.clone()),
                ));
            }
        }
        for (group_name, items) in grouped_custom {
            context_menu_submenu(ui, ContextMenuIcon::Open, &group_name, |ui| {
                for custom in items {
                    if ui.button(&custom.name).clicked() {
                        action = Some(ContextAction::Integration(
                            integrations::build_custom_action(custom, dir, true, wt_exe.clone()),
                        ));
                        ui.close();
                    }
                }
            });
        }
    }

    // Grupo 3: Cierre anclado (siempre el último elemento).
    context_separator(ui);
    if context_menu_row(
        ui,
        ContextMenuIcon::Properties,
        s.properties,
        Some("Alt+Enter"),
        false,
    )
    .clicked()
    {
        action = Some(ContextAction::Properties(vec![dir.to_path_buf()]));
    }

    action
}

impl YexApp {
    pub(crate) fn show_central(&mut self, ui: &mut egui::Ui) {
        let has_clipboard = self.has_file_clipboard();
        let hide_known_extensions = self.config.hide_known_extensions;
        let view_mode = self.config.view_mode;
        let columns = self.config.columns;
        let column_widths = self.config.column_widths;
        let pinned_keys = self.pinned_path_keys();
        let integrations = self.available_integrations.clone();
        let tab_options = TabUiOptions {
            has_clipboard,
            hide_known_extensions,
            view_mode,
            columns: &columns,
            column_widths,
            pinned: &pinned_keys,
            integrations: &integrations,
            lang: self.lang,
            trash_busy: self.trash_busy,
            archive_busy: self.archive_busy,
        };
        let dark_mode = self.dark_mode;
        let content = content_bg(dark_mode);
        let mut action: Option<TabAction> = None;
        let mut zoom_steps: i32 = 0;
        let drop_target_state = Arc::clone(&self.drop_target_state);
        let dnd_hover = self.dnd_hover_snapshot.clone();
        let mut native_drag_candidate = self.native_drag_candidate.take();
        let mut pending_native_drag = self.pending_native_drag.take();
        let mut dnd = NativeDndUi {
            drop_target_state: &drop_target_state,
            dnd_hover: &dnd_hover,
            native_drag_candidate: &mut native_drag_candidate,
            pending_native_drag: &mut pending_native_drag,
        };

        let panel_resp = egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(content)
                    .inner_margin(Margin::symmetric(6, 6)),
            )
            .show(ui, |ui| {
                let area_rect = ui.available_rect_before_wrap();
                let can_zoom_view = !self.overlay_open()
                    && !self.active().is_recycle_bin()
                    && !self.active().is_archive();
                if can_zoom_view {
                    let pointer_in_area = ui.ctx().input(|input| {
                        input
                            .pointer
                            .hover_pos()
                            .is_some_and(|pos| area_rect.contains(pos))
                    });
                    if pointer_in_area {
                        let delta_y = ui.ctx().input_mut(|input| {
                            if !input.modifiers.ctrl {
                                return 0.0_f32;
                            }
                            let mut sum = 0.0_f32;
                            input.events.retain(|event| match event {
                                egui::Event::MouseWheel { delta, .. } => {
                                    sum += delta.y;
                                    false
                                }
                                egui::Event::Zoom(factor) if (*factor - 1.0).abs() > 0.001 => {
                                    sum += if *factor > 1.0 { 1.0 } else { -1.0 };
                                    false
                                }
                                _ => true,
                            });
                            sum
                        });
                        if delta_y > 0.0 {
                            zoom_steps = 1;
                        } else if delta_y < 0.0 {
                            zoom_steps = -1;
                        }
                    }
                }
                action = self.show_pane(ui, self.active_tab, &tab_options, &mut dnd);
            });
        let _ = panel_resp;
        self.native_drag_candidate = native_drag_candidate;
        if pending_native_drag.is_some() {
            self.pending_native_drag = pending_native_drag;
        }

        if zoom_steps > 0 {
            self.step_view_mode(true);
        } else if zoom_steps < 0 {
            self.step_view_mode(false);
        }

        if let Some(action) = action {
            self.handle_tab_action_for(self.active_tab, action);
        }
    }

    pub(crate) fn show_pane(
        &mut self,
        ui: &mut egui::Ui,
        tab_index: usize,
        options: &TabUiOptions<'_>,
        dnd: &mut NativeDndUi<'_>,
    ) -> Option<TabAction> {
        if tab_index >= self.tabs.len() {
            return None;
        }

        let pane_rect = ui.available_rect_before_wrap();
        let current_dir = self.tabs[tab_index].current_dir().map(Path::to_path_buf);
        if let Some(dir) = &current_dir {
            register_drop_zone(
                dnd.drop_target_state,
                pane_rect,
                native_dnd::DropTargetKind::Background(dir.clone()),
            );
        }

        let action = {
            let tab = &mut self.tabs[tab_index];
            tab.show(ui, options, &mut self.thumbnails, dnd)
        };
        if action.is_some() {
            return action;
        }

        let current_dir = current_dir?;
        if dnd.dnd_hover.effect != native_dnd::ResolvedDropEffect::None
            && matches!(
                &dnd.dnd_hover.hovered_kind,
                Some(native_dnd::DropTargetKind::Background(hovered)) if hovered == &current_dir
            )
        {
            let painter = ui.painter();
            paint_drop_target(painter, pane_rect.shrink(2.0));
            let copy = dnd.dnd_hover.effect == native_dnd::ResolvedDropEffect::Copy;
            painter.text(
                pane_rect.center_bottom() - Vec2::new(0.0, 14.0),
                Align2::CENTER_BOTTOM,
                options.lang.drop_hint(copy, &current_dir),
                FontId::proportional(12.0),
                ui.visuals().strong_text_color(),
            );
        }

        None
    }
}

impl Tab {
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
        dnd: &mut NativeDndUi<'_>,
    ) -> Option<TabAction> {
        if self.is_recycle_bin() {
            return self.show_recycle_bin(ui, options, thumbnails);
        }
        if self.is_archive() {
            return self.show_archive(ui, options, thumbnails);
        }

        let lang = options.lang;
        let s = lang.strings();

        if self.loading {
            ui.add_space((ui.available_height() * 0.30).max(24.0));
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.add_space(6.0);
                ui.label(RichText::new(s.view_reading_folder).weak());
            });
            return None;
        }

        if let Some(error) = &self.error {
            let mut retry = false;
            let error_color = ui.visuals().error_fg_color;
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(s.view_folder_open_error).size(16.0).strong());
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(error).color(error_color)).wrap());
                ui.add_space(10.0);
                if ui.button(s.retry).clicked() {
                    retry = true;
                }
            });
            return retry.then_some(TabAction::Retry);
        }

        if self.search.active {
            if let Some(error) = &self.search.error {
                let error_color = ui.visuals().error_fg_color;
                ui.add_space((ui.available_height() * 0.26).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(s.view_search_error).strong());
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(error).color(error_color)).wrap());
                });
                return None;
            }

            if self.filter.trim().is_empty() {
                ui.add_space((ui.available_height() * 0.28).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(s.view_search_prompt_title).strong());
                    ui.add_space(6.0);
                    ui.label(RichText::new(s.view_search_prompt_body).weak());
                });
                return None;
            }

            if self.search.loading {
                ui.add_space((ui.available_height() * 0.28).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(lang.search_progress(self.filter.trim(), self.search.found))
                            .weak(),
                    );
                });
                return None;
            }

            if self.search.results.is_empty() {
                let mut message = lang.search_no_matches(self.filter.trim());
                if self.search.errors > 0 {
                    message.push_str(&lang.search_unreadable_folders(self.search.errors));
                }
                ui.add_space((ui.available_height() * 0.30).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(message).weak());
                });
                return None;
            }

            return self.show_entries(ui, options, thumbnails, dnd);
        }

        if self.visible.is_empty() {
            return self.show_empty_state(ui, options);
        }

        self.show_entries(ui, options, thumbnails, dnd)
    }

    fn show_recycle_bin(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
    ) -> Option<TabAction> {
        let lang = options.lang;
        let s = lang.strings();

        if let Some(action) = self.show_trash_action_bar(ui, options) {
            return Some(action);
        }
        ui.add_space(4.0);

        if self.loading {
            ui.add_space((ui.available_height() * 0.30).max(24.0));
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.add_space(6.0);
                ui.label(RichText::new(s.trash_reading).weak());
            });
            return None;
        }

        if let Some(error) = &self.error {
            let mut retry = false;
            let error_color = ui.visuals().error_fg_color;
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(s.trash_title).size(16.0).strong());
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(error).color(error_color)).wrap());
                ui.add_space(10.0);
                if ui.button(s.retry).clicked() {
                    retry = true;
                }
            });
            return retry.then_some(TabAction::Retry);
        }

        if self.visible.is_empty() {
            return self.show_trash_empty_state(ui, options);
        }

        self.show_trash_table(ui, options, thumbnails)
    }

    fn show_trash_action_bar(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
    ) -> Option<TabAction> {
        let s = options.lang.strings();
        let dark_mode = ui.visuals().dark_mode;
        let border = border_color(dark_mode);
        let raised = surface_raised(dark_mode);
        let has_entries = !self.trash_entries.is_empty();
        let has_selection = !self.selected.is_empty();
        let can_interact = !options.trash_busy && !self.loading;
        let mut action: Option<TrashAction> = None;

        egui::Frame::NONE
            .fill(raised)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 26.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        let restore_label = if has_selection {
                            s.trash_restore
                        } else {
                            s.trash_restore_all
                        };
                        let restore_enabled =
                            can_interact && (has_selection || has_entries);
                        if ui
                            .add_enabled(
                                restore_enabled,
                                egui::Button::new(RichText::new(restore_label).size(12.5))
                                    .min_size(Vec2::new(0.0, 24.0)),
                            )
                            .clicked()
                        {
                            let items = if has_selection {
                                self.selected_trash_items()
                            } else {
                                self.trash_entries
                                    .iter()
                                    .map(|entry| entry.item.clone())
                                    .collect()
                            };
                            if !items.is_empty() {
                                action = Some(TrashAction::Restore(items));
                            }
                        }

                        let delete_enabled = can_interact && has_selection;
                        if ui
                            .add_enabled(
                                delete_enabled,
                                egui::Button::new(
                                    RichText::new(s.trash_delete_permanent).size(12.5),
                                )
                                .min_size(Vec2::new(0.0, 24.0)),
                            )
                            .clicked()
                        {
                            let items = self.selected_trash_items();
                            if !items.is_empty() {
                                action = Some(TrashAction::ConfirmPurge(items));
                            }
                        }

                        if options.trash_busy {
                            ui.add_space(4.0);
                            ui.spinner();
                            ui.label(RichText::new(s.trash_processing).size(12.0).weak());
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let empty_enabled = can_interact && has_entries;
                            let error_color = ui.visuals().error_fg_color;
                            let text = if empty_enabled {
                                RichText::new(s.trash_empty).size(12.5).color(error_color)
                            } else {
                                RichText::new(s.trash_empty).size(12.5)
                            };
                            let mut button = egui::Button::new(text).min_size(Vec2::new(0.0, 24.0));
                            if empty_enabled {
                                button = button
                                    .fill(Color32::from_rgba_unmultiplied(
                                        239,
                                        68,
                                        68,
                                        if dark_mode { 24 } else { 18 },
                                    ))
                                    .stroke(Stroke::new(
                                        1.0,
                                        Color32::from_rgba_unmultiplied(
                                            239,
                                            68,
                                            68,
                                            if dark_mode { 95 } else { 85 },
                                        ),
                                    ));
                            }
                            if ui.add_enabled(empty_enabled, button).clicked() {
                                action = Some(TrashAction::ConfirmEmpty);
                            }
                        });
                    },
                );
            });

        action.map(TabAction::Trash)
    }

    fn show_trash_empty_state(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
    ) -> Option<TabAction> {
        let lang = options.lang;
        let s = lang.strings();
        let message = if self.filter.is_empty() {
            s.trash_is_empty.to_owned()
        } else {
            lang.filter_no_matches(&self.filter)
        };

        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
        if response.clicked() {
            self.clear_selection();
        }
        if ui.is_rect_visible(rect) {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                message,
                FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
        }

        let mut action = None;
        response.context_menu(|ui| {
            if ui.button(s.refresh).clicked() {
                action = Some(TrashAction::Refresh);
                ui.close();
            }
        });

        action.map(TabAction::Trash)
    }

    fn show_trash_table(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
    ) -> Option<TabAction> {
        let mut sort_click: Option<TrashSortColumn> = None;
        let mut row_click: Option<(usize, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut trash_action: Option<TrashAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let compact = ui.available_width() < 620.0;

        let name_sort =
            (self.trash_sort_column == TrashSortColumn::Name).then_some(self.trash_sort_ascending);
        let location_sort = (self.trash_sort_column == TrashSortColumn::OriginalLocation)
            .then_some(self.trash_sort_ascending);
        let deleted_sort = (self.trash_sort_column == TrashSortColumn::Deleted)
            .then_some(self.trash_sort_ascending);
        let size_sort =
            (self.trash_sort_column == TrashSortColumn::Size).then_some(self.trash_sort_ascending);

        let content_rect = ui.available_rect_before_wrap();
        let viewport_h = (content_rect.height() - HEADER_HEIGHT).max(0.0);
        self.view_layout = ViewLayoutMetrics {
            view_mode: ViewMode::Details,
            rows_per_page: ((viewport_h / ROW_HEIGHT).floor() as usize).max(1),
            ..ViewLayoutMetrics::default()
        };
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let selection_fill = ui.visuals().selection.bg_fill;
        let selection_stroke = ui.visuals().selection.stroke.color;
        let focus_accent = ui.visuals().hyperlink_color;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let table_clip = ui.clip_rect();
        let table_left = content_rect.left();
        let table_right = content_rect.right();

        let total_content_h = self.visible.len() as f32 * ROW_HEIGHT;
        let entries = &self.trash_entries;
        let scroll_row = if self.scroll_to_selected {
            self.focus_visible_position()
        } else {
            None
        };
        let focus_position = self.focus_index;
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);
        let pending_scroll = self.pending_marquee_scroll.take();
        if let Some(offset) = pending_scroll {
            self.last_scroll_offset.y = offset.y;
        }

        let collect_marquee_rects =
            self.marquee.is_some() || ui.input(|input| input.pointer.primary_pressed() || input.pointer.primary_down());
        let mut table = TableBuilder::new(ui)
            .id_salt(("yex_trash_table", self.id))
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .cell_margin(Margin::symmetric(8, 3))
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .column(
                Column::initial(if compact { 160.0 } else { 250.0 })
                    .at_least(120.0)
                    .clip(true),
            )
            .column(
                Column::remainder()
                    .at_least(if compact { 160.0 } else { 300.0 })
                    .clip(true),
            )
            .column(
                Column::initial(if compact { 130.0 } else { 165.0 }).at_least(110.0),
            )
            .column(
                Column::initial(if compact { 80.0 } else { 110.0 }).at_least(70.0),
            );

        if let Some(offset) = pending_scroll {
            table = table.vertical_scroll_offset(offset.y);
        } else if scroll_to_top {
            table = table.vertical_scroll_offset(0.0);
        } else if let Some(row) = scroll_row {
            let item_top = row as f32 * ROW_HEIGHT;
            let item_bottom = item_top + ROW_HEIGHT;
            let next = ensure_visible_offset(
                self.last_scroll_offset.y,
                viewport_h,
                total_content_h,
                item_top,
                item_bottom,
            );
            table = table.vertical_scroll_offset(next);
        }

        let visible = &self.visible;
        let selected = &self.selected;
        let s = options.lang.strings();

        let table_output = table
            .header(HEADER_HEIGHT, |mut header| {
                header.col(|ui| {
                    if trash_sort_header(ui, s.col_name, name_sort, false) {
                        sort_click = Some(TrashSortColumn::Name);
                    }
                });
                header.col(|ui| {
                    if trash_sort_header(ui, s.trash_col_original_location, location_sort, false) {
                        sort_click = Some(TrashSortColumn::OriginalLocation);
                    }
                });
                header.col(|ui| {
                    if trash_sort_header(ui, s.trash_col_deleted, deleted_sort, true) {
                        sort_click = Some(TrashSortColumn::Deleted);
                    }
                });
                header.col(|ui| {
                    if trash_sort_header(ui, s.col_size, size_sort, true) {
                        sort_click = Some(TrashSortColumn::Size);
                    }
                });
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, visible.len(), |mut row| {
                    let visible_position = row.index();
                    let Some(entry) = visible
                        .get(visible_position)
                        .and_then(|&index| entries.get(index))
                    else {
                        return;
                    };

                    let display_name = display_file_name(
                        &entry.name,
                        entry.is_dir,
                        options.hide_known_extensions,
                    );
                    let is_selected = selected.contains(&entry.id_key);

                    row.col(|ui| {
                        let row_rect = egui::Rect::from_min_max(
                            egui::pos2(table_left + 2.0, ui.max_rect().top() + 1.0),
                            egui::pos2(table_right - 2.0, ui.max_rect().bottom() - 1.0),
                        );
                        let fill = if is_selected {
                            Some(selection_fill)
                        } else if ui.ctx().rect_contains_pointer(ui.layer_id(), row_rect) {
                            Some(hover_fill)
                        } else {
                            None
                        };
                        if let Some(fill) = fill {
                            ui.ctx()
                                .layer_painter(ui.layer_id())
                                .with_clip_rect(table_clip)
                                .rect_filled(row_rect, egui::CornerRadius::same(4), fill);
                        }
                        if focus_position == Some(visible_position) {
                            let ring_color = if is_selected {
                                selection_stroke
                            } else {
                                focus_accent
                            };
                            ui.ctx()
                                .layer_painter(ui.layer_id())
                                .with_clip_rect(table_clip)
                                .rect_stroke(
                                    row_rect,
                                    egui::CornerRadius::same(4),
                                    Stroke::new(1.5, ring_color),
                                    egui::StrokeKind::Inside,
                                );
                        }

                        ui.horizontal(|ui| {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            paint_trash_entry_visual(
                                ui.ctx(),
                                ui.painter(),
                                icon_rect,
                                entry,
                                ui.visuals().dark_mode,
                                thumbnails,
                            );
                            let response = ui.add(
                                egui::Label::new(display_name.as_str())
                                    .truncate()
                                    .selectable(false),
                            );
                            response.on_hover_text(entry.original_path.display().to_string());
                        });
                    });

                    row.col(|ui| {
                        let response = ui.add(
                            egui::Label::new(RichText::new(entry.original_location.as_str()).weak())
                                .truncate()
                                .selectable(false),
                        );
                        response.on_hover_text(entry.original_path.display().to_string());
                    });

                    row.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.monospace(format_trash_deleted(entry.item.time_deleted));
                        });
                    });

                    row.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let size_text = format_trash_size(entry.size, options.lang);
                            if matches!(entry.size, TrashSize::Unknown) {
                                ui.weak(size_text);
                            } else {
                                ui.monospace(size_text);
                            }
                        });
                    });

                    let response = row.response();
                    if collect_marquee_rects {
                        item_rects.push((entry.id_key.clone(), response.rect));
                    }
                    if response.clicked() {
                        row_click = Some((visible_position, modifiers));
                    }
                    if response.secondary_clicked() {
                        context_click = Some((visible_position, is_selected));
                    }

                    response.context_menu(|ui| {
                        if let Some(action) = trash_entry_context_menu(
                            ui,
                            entry,
                            is_selected,
                            selected,
                            entries,
                            options,
                        ) {
                            trash_action = Some(action);
                            ui.close();
                        }
                    });
                });
            });

        let scroll_y = table_output.state.clamped_offset().y;
        self.last_scroll_offset.y = scroll_y;
        self.scroll_to_selected = false;
        let viewport = MarqueeViewport {
            viewport_rect: table_output.inner_rect,
            scroll_offset: Vec2::new(0.0, scroll_y),
            content_size: Vec2::new(content_rect.width(), total_content_h),
            horizontal: false,
        };
        if let Some(frame) = self.begin_marquee_frame(
            ui,
            &viewport,
            &item_rects,
            content_rect.top() + HEADER_HEIGHT + 2.0,
        ) {
            let items_content = self.row_marquee_items_content(
                ROW_HEIGHT,
                content_rect.width(),
                frame.selection_rect_content,
            );
            self.complete_marquee_frame(ui, &viewport, frame, &items_content);
        }

        if let Some(column) = sort_click {
            self.set_trash_sort(column);
        }
        if let Some((position, was_selected)) = context_click
            && !was_selected
        {
            self.select_row(position, Modifiers::NONE);
        }
        if let Some((position, modifiers)) = row_click {
            self.select_row(position, modifiers);
        }

        trash_action.map(TabAction::Trash)
    }

    fn show_archive(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
    ) -> Option<TabAction> {
        let s = options.lang.strings();

        if let Some(action) = self.show_archive_action_bar(ui, options) {
            return Some(action);
        }
        ui.add_space(4.0);

        if self.loading {
            ui.add_space((ui.available_height() * 0.30).max(24.0));
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.add_space(6.0);
                ui.label(RichText::new(s.archive_reading).weak());
            });
            return None;
        }

        if let Some(error) = &self.error {
            let mut retry = false;
            let error_color = ui.visuals().error_fg_color;
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(s.view_folder_open_error).size(16.0).strong());
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(error).color(error_color)).wrap());
                ui.add_space(10.0);
                if ui.button(s.retry).clicked() {
                    retry = true;
                }
            });
            return retry.then_some(TabAction::Retry);
        }

        if self.visible.is_empty() {
            ui.add_space((ui.available_height() * 0.26).max(24.0));
            ui.vertical_centered(|ui| {
                let message = if self.filter.trim().is_empty() {
                    s.archive_empty
                } else {
                    s.view_empty_folder
                };
                ui.label(RichText::new(message).weak());
            });
            return None;
        }

        self.show_archive_table(ui, options, thumbnails)
    }

    fn show_archive_action_bar(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
    ) -> Option<TabAction> {
        let s = options.lang.strings();
        let dark_mode = ui.visuals().dark_mode;
        let border = border_color(dark_mode);
        let raised = surface_raised(dark_mode);
        let has_selection = !self.selected.is_empty();
        let can_interact = !options.archive_busy && !self.loading && self.archive_index.is_some();
        let mut action: Option<ArchiveAction> = None;

        egui::Frame::NONE
            .fill(raised)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 26.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        if ui
                            .add_enabled(
                                can_interact && has_selection,
                                egui::Button::new(
                                    RichText::new(s.archive_extract_selected).size(12.5),
                                )
                                .min_size(Vec2::new(0.0, 24.0)),
                            )
                            .clicked()
                        {
                            let items = self.selected_archive_inner_paths();
                            if !items.is_empty() {
                                action = Some(ArchiveAction::ExtractSelected(items));
                            }
                        }

                        if ui
                            .add_enabled(
                                can_interact,
                                egui::Button::new(RichText::new(s.archive_extract_all).size(12.5))
                                    .min_size(Vec2::new(0.0, 24.0)),
                            )
                            .clicked()
                        {
                            action = Some(ArchiveAction::ExtractAll);
                        }

                        if options.archive_busy {
                            ui.add_space(4.0);
                            ui.spinner();
                            ui.label(RichText::new(s.archive_extracting).size(12.0).weak());
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(s.archive_read_only_badge)
                                    .size(11.5)
                                    .weak(),
                            );
                        });
                    },
                );
            });

        action.map(TabAction::Archive)
    }

    fn show_archive_table(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
    ) -> Option<TabAction> {
        let mut sort_click: Option<ArchiveSortColumn> = None;
        let mut row_click: Option<(usize, Modifiers)> = None;
        let mut row_double_click: Option<usize> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut archive_action: Option<ArchiveAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let compact = ui.available_width() < 620.0;

        let name_sort = (self.archive_sort_column == ArchiveSortColumn::Name)
            .then_some(self.archive_sort_ascending);
        let size_sort = (self.archive_sort_column == ArchiveSortColumn::Size)
            .then_some(self.archive_sort_ascending);
        let compressed_sort = (self.archive_sort_column == ArchiveSortColumn::CompressedSize)
            .then_some(self.archive_sort_ascending);
        let modified_sort = (self.archive_sort_column == ArchiveSortColumn::Modified)
            .then_some(self.archive_sort_ascending);

        let content_rect = ui.available_rect_before_wrap();
        let viewport_h = (content_rect.height() - HEADER_HEIGHT).max(0.0);
        self.view_layout = ViewLayoutMetrics {
            view_mode: ViewMode::Details,
            rows_per_page: ((viewport_h / ROW_HEIGHT).floor() as usize).max(1),
            ..ViewLayoutMetrics::default()
        };
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let selection_fill = ui.visuals().selection.bg_fill;
        let selection_stroke = ui.visuals().selection.stroke.color;
        let focus_accent = ui.visuals().hyperlink_color;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let table_clip = ui.clip_rect();
        let table_left = content_rect.left();
        let table_right = content_rect.right();

        let total_content_h = self.visible.len() as f32 * ROW_HEIGHT;
        let entries = &self.archive_entries;
        let scroll_row = if self.scroll_to_selected {
            self.focus_visible_position()
        } else {
            None
        };
        let focus_position = self.focus_index;
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);
        let pending_scroll = self.pending_marquee_scroll.take();
        if let Some(offset) = pending_scroll {
            self.last_scroll_offset.y = offset.y;
        }

        let collect_marquee_rects =
            self.marquee.is_some() || ui.input(|input| input.pointer.primary_pressed() || input.pointer.primary_down());
        let mut table = TableBuilder::new(ui)
            .id_salt(("yex_archive_table", self.id))
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .cell_margin(Margin::symmetric(8, 3))
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .column(
                Column::remainder()
                    .at_least(if compact { 180.0 } else { 280.0 })
                    .clip(true),
            )
            .column(Column::initial(if compact { 82.0 } else { 105.0 }).at_least(70.0))
            .column(Column::initial(if compact { 86.0 } else { 112.0 }).at_least(76.0))
            .column(Column::initial(if compact { 130.0 } else { 165.0 }).at_least(110.0));

        if let Some(offset) = pending_scroll {
            table = table.vertical_scroll_offset(offset.y);
        } else if scroll_to_top {
            table = table.vertical_scroll_offset(0.0);
        } else if let Some(row) = scroll_row {
            let item_top = row as f32 * ROW_HEIGHT;
            let item_bottom = item_top + ROW_HEIGHT;
            let next = ensure_visible_offset(
                self.last_scroll_offset.y,
                viewport_h,
                total_content_h,
                item_top,
                item_bottom,
            );
            table = table.vertical_scroll_offset(next);
        }

        let visible = &self.visible;
        let selected = &self.selected;
        let s = options.lang.strings();

        let table_output = table
            .header(HEADER_HEIGHT, |mut header| {
                header.col(|ui| {
                    if trash_sort_header(ui, s.col_name, name_sort, false) {
                        sort_click = Some(ArchiveSortColumn::Name);
                    }
                });
                header.col(|ui| {
                    if trash_sort_header(ui, s.col_size, size_sort, true) {
                        sort_click = Some(ArchiveSortColumn::Size);
                    }
                });
                header.col(|ui| {
                    if trash_sort_header(ui, s.archive_col_compressed, compressed_sort, true) {
                        sort_click = Some(ArchiveSortColumn::CompressedSize);
                    }
                });
                header.col(|ui| {
                    if trash_sort_header(ui, s.col_modified_long, modified_sort, true) {
                        sort_click = Some(ArchiveSortColumn::Modified);
                    }
                });
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, visible.len(), |mut row| {
                    let visible_position = row.index();
                    let Some(entry) = visible
                        .get(visible_position)
                        .and_then(|&index| entries.get(index))
                    else {
                        return;
                    };

                    let display_name = display_file_name(
                        &entry.name,
                        entry.is_dir,
                        options.hide_known_extensions,
                    );
                    let is_selected = selected.contains(&entry.virtual_path);

                    row.col(|ui| {
                        let row_rect = egui::Rect::from_min_max(
                            egui::pos2(table_left + 2.0, ui.max_rect().top() + 1.0),
                            egui::pos2(table_right - 2.0, ui.max_rect().bottom() - 1.0),
                        );
                        let fill = if is_selected {
                            Some(selection_fill)
                        } else if ui.ctx().rect_contains_pointer(ui.layer_id(), row_rect) {
                            Some(hover_fill)
                        } else {
                            None
                        };
                        if let Some(fill) = fill {
                            ui.ctx()
                                .layer_painter(ui.layer_id())
                                .with_clip_rect(table_clip)
                                .rect_filled(row_rect, egui::CornerRadius::same(4), fill);
                        }
                        if focus_position == Some(visible_position) {
                            let ring_color = if is_selected {
                                selection_stroke
                            } else {
                                focus_accent
                            };
                            ui.ctx()
                                .layer_painter(ui.layer_id())
                                .with_clip_rect(table_clip)
                                .rect_stroke(
                                    row_rect,
                                    egui::CornerRadius::same(4),
                                    Stroke::new(1.5, ring_color),
                                    egui::StrokeKind::Inside,
                                );
                        }

                        ui.horizontal(|ui| {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            paint_archive_entry_visual(
                                ui.ctx(),
                                ui.painter(),
                                icon_rect,
                                entry,
                                ui.visuals().dark_mode,
                                thumbnails,
                            );
                            let response = ui.add(
                                egui::Label::new(display_name.as_str())
                                    .truncate()
                                    .selectable(false),
                            );
                            response.on_hover_text(entry.inner_path.as_str());
                        });
                    });

                    row.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if entry.is_dir {
                                ui.weak("—");
                            } else {
                                ui.monospace(format_size(entry.size));
                            }
                        });
                    });

                    row.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if entry.is_dir {
                                ui.weak("—");
                            } else {
                                ui.monospace(format_size(entry.compressed_size));
                            }
                        });
                    });

                    row.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.monospace(format_optional_datetime(entry.modified));
                        });
                    });

                    let response = row.response();
                    if collect_marquee_rects {
                        item_rects.push((entry.virtual_path.clone(), response.rect));
                    }
                    if response.double_clicked() {
                        row_double_click = Some(visible_position);
                    } else if response.clicked() {
                        row_click = Some((visible_position, modifiers));
                    }
                    if response.secondary_clicked() {
                        context_click = Some((visible_position, is_selected));
                    }

                    response.context_menu(|ui| {
                        if let Some(action) = archive_entry_context_menu(
                            ui,
                            entry,
                            is_selected,
                            selected,
                            entries,
                            options,
                        ) {
                            archive_action = Some(action);
                            ui.close();
                        }
                    });
                });
            });

        let scroll_y = table_output.state.clamped_offset().y;
        self.last_scroll_offset.y = scroll_y;
        self.scroll_to_selected = false;
        let viewport = MarqueeViewport {
            viewport_rect: table_output.inner_rect,
            scroll_offset: Vec2::new(0.0, scroll_y),
            content_size: Vec2::new(content_rect.width(), total_content_h),
            horizontal: false,
        };
        if let Some(frame) = self.begin_marquee_frame(
            ui,
            &viewport,
            &item_rects,
            content_rect.top() + HEADER_HEIGHT + 2.0,
        ) {
            let items_content = self.row_marquee_items_content(
                ROW_HEIGHT,
                content_rect.width(),
                frame.selection_rect_content,
            );
            self.complete_marquee_frame(ui, &viewport, frame, &items_content);
        }

        if let Some(column) = sort_click {
            self.set_archive_sort(column);
        }
        if let Some((position, was_selected)) = context_click
            && !was_selected
        {
            self.select_row(position, Modifiers::NONE);
        }
        if let Some(position) = row_double_click {
            return self.activate_row(position);
        }
        if let Some((position, modifiers)) = row_click {
            self.select_row(position, modifiers);
        }

        archive_action.map(TabAction::Archive)
    }

    pub(crate) fn show_entries(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
        dnd: &mut NativeDndUi<'_>,
    ) -> Option<TabAction> {
        let current_dir = self.current_dir().map(Path::to_path_buf)?;
        let content_rect = ui.available_rect_before_wrap();
        let background = ui.interact(
            content_rect,
            ui.scope_id().with("yex_folder_background"),
            Sense::click(),
        );
        let mut folder_action = None;
        background.context_menu(|ui| {
            let menu_options = FolderMenuOptions {
                has_clipboard: options.has_clipboard,
                pinned: options.pinned.contains(&pinned_key(&current_dir)),
                integrations: options.integrations,
                lang: options.lang,
                show_open: false,
                show_pin: false,
                show_refresh: true,
            };
            if let Some(action) = folder_context_menu(ui, &current_dir, &menu_options) {
                folder_action = Some(action);
                ui.close();
            }
        });
        if let Some(action) = folder_action {
            return Some(TabAction::Context(action));
        }

        match options.view_mode {
            ViewMode::Details => self.show_table(ui, options, thumbnails, dnd),
            ViewMode::List => self.show_list(ui, options, thumbnails, dnd),
            ViewMode::SmallIcons | ViewMode::LargeIcons | ViewMode::GiantIcons => {
                self.show_icons(ui, options, thumbnails, options.view_mode, dnd)
            }
        }
    }

    pub(crate) fn show_empty_state(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
    ) -> Option<TabAction> {
        let lang = options.lang;
        let s = lang.strings();
        let message = if self.filter.is_empty() {
            s.view_empty_folder.to_owned()
        } else {
            lang.filter_no_matches(&self.filter)
        };
        let current_dir = self.current_dir().map(Path::to_path_buf)?;

        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
        if response.clicked() {
            self.clear_selection();
        }
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            painter.text(
                rect.center() + Vec2::new(0.0, -10.0),
                Align2::CENTER_CENTER,
                message,
                FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
            painter.text(
                rect.center() + Vec2::new(0.0, 14.0),
                Align2::CENTER_CENTER,
                s.view_empty_right_click_hint,
                FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
        }

        let mut action = None;
        response.context_menu(|ui| {
            let menu_options = FolderMenuOptions {
                has_clipboard: options.has_clipboard,
                pinned: options.pinned.contains(&pinned_key(&current_dir)),
                integrations: options.integrations,
                lang,
                show_open: false,
                show_pin: true,
                show_refresh: true,
            };
            if let Some(context_action) = folder_context_menu(ui, &current_dir, &menu_options) {
                action = Some(context_action);
                ui.close();
            }
        });

        action.map(TabAction::Context)
    }

    pub(crate) fn show_table(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
        dnd: &mut NativeDndUi<'_>,
    ) -> Option<TabAction> {
        advance_drag_candidate(ui, &mut *dnd);
        let search_active = self.search.active;
        let mut sort_click: Option<SortColumn> = None;
        let mut row_click: Option<(usize, bool, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut context_action: Option<ContextAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let compact = ui.available_width() < 620.0;

        let name_sort = (self.sort_column == SortColumn::Name).then_some(self.sort_ascending);
        let size_sort = (self.sort_column == SortColumn::Size).then_some(self.sort_ascending);
        let modified_sort =
            (self.sort_column == SortColumn::Modified).then_some(self.sort_ascending);
        let created_sort = (self.sort_column == SortColumn::Created).then_some(self.sort_ascending);
        let kind_sort = (self.sort_column == SortColumn::Kind).then_some(self.sort_ascending);
        let columns = *options.columns;
        let mut pending_columns: Option<ColumnSettings> = None;
        let mut next_widths = options.column_widths.clamped();
        let mut widths_changed = false;
        let mut reset_widths = false;

        let content_rect = ui.available_rect_before_wrap();
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let selection_fill = ui.visuals().selection.bg_fill;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let sep_color = border_color(ui.visuals().dark_mode);
        let accent = ui.visuals().hyperlink_color;
        let focus_accent = accent;

        let row_height = if search_active { 36.0 } else { ROW_HEIGHT };
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);
        if scroll_to_top {
            self.last_scroll_offset = Vec2::ZERO;
        }
        let pending_scroll = self.pending_marquee_scroll.take();
        if let Some(offset) = pending_scroll {
            self.last_scroll_offset.y = offset.y;
        }
        let current_scroll_x = self.last_scroll_offset.x;
        let current_scroll_y = self.last_scroll_offset.y;
        let entries = if search_active {
            &self.search.results
        } else {
            &self.entries
        };
        let selected_position = if self.scroll_to_selected {
            self.focus_visible_position()
        } else {
            None
        };
        let focus_position = self.focus_index;
        let collect_marquee_rects = self.marquee.is_some()
            || ui.input(|input| input.pointer.primary_pressed() || input.pointer.primary_down());

        // Columnas activas compartidas exactamente entre cabecera y filas virtualizadas.
        let mut active_cols: Vec<(SortColumn, f32)> = Vec::with_capacity(5);
        active_cols.push((SortColumn::Name, next_widths.name));
        if columns.size {
            active_cols.push((SortColumn::Size, next_widths.size));
        }
        if columns.modified {
            active_cols.push((SortColumn::Modified, next_widths.modified));
        }
        if columns.created {
            active_cols.push((SortColumn::Created, next_widths.created));
        }
        if columns.kind {
            active_cols.push((SortColumn::Kind, next_widths.kind));
        }

        let other_cols_sum: f32 = active_cols.iter().skip(1).map(|(_, w)| *w).sum();
        let viewport_w = content_rect.width().max(200.0);
        // Si la tabla es más estrecha que el viewport, ampliamos Nombre visualmente para llenar el ancho
        // sin alterar el valor persistido hasta que el usuario arrastre el separador.
        let render_name_w = next_widths
            .name
            .max((viewport_w - other_cols_sum - 14.0).max(ColumnWidths::MIN_NAME));
        active_cols[0].1 = render_name_w;
        let total_table_w: f32 = active_cols.iter().map(|(_, w)| *w).sum::<f32>().max(viewport_w);
        let max_scroll_x = (total_table_w - viewport_w).max(0.0);

        let mut horizontal_scroll_override: Option<f32> = scroll_to_top.then_some(0.0);
        let mut wheel_vertical_delta: Option<f32> = None;
        let wheel_delta = ui.input(|input| input.smooth_scroll_delta);
        let pointer_over_content = ui.input(|input| {
            input
                .pointer
                .hover_pos()
                .is_some_and(|pos| content_rect.contains(pos))
        });
        let has_wheel_event = wheel_delta.x.abs() > 0.0 || wheel_delta.y.abs() > 0.0;
        if pointer_over_content && has_wheel_event {
            let resolved = resolve_wheel_scroll_delta(
                ViewMode::Details,
                wheel_delta,
                modifiers.ctrl,
                modifiers.shift,
            );
            if modifiers.ctrl {
                horizontal_scroll_override = Some(current_scroll_x);
                wheel_vertical_delta = Some(0.0);
            } else if modifiers.shift || resolved.dx.abs() > 0.0 {
                horizontal_scroll_override = Some(clamp_scroll_offset(
                    current_scroll_x,
                    resolved.dx,
                    total_table_w,
                    viewport_w,
                ));
                wheel_vertical_delta = Some(resolved.dy);
            } else {
                horizontal_scroll_override = Some(current_scroll_x);
                wheel_vertical_delta = Some(resolved.dy);
            }
            ui.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
        }

        let visible = &self.visible;
        let selected = &self.selected;
        let current_dir = self.current_dir().map(Path::to_path_buf)?;
        let s = options.lang.strings();
        let mut measured_viewport_h = 0.0_f32;

        let mut hscroll = egui::ScrollArea::horizontal()
            .id_salt(("yex_table_hscroll", self.id, search_active))
            .auto_shrink([false, false]);
        if let Some(offset_x) = horizontal_scroll_override {
            hscroll = hscroll.horizontal_scroll_offset(offset_x);
        }
        let table_scroll = hscroll.show(ui, |ui| {
                ui.set_min_width(total_table_w);
                ui.spacing_mut().item_spacing.y = 0.0;

                // --- Cabecera fija sincronizada con los anchos exactos ---
                let (header_rect, _) = ui.allocate_exact_size(
                    Vec2::new(total_table_w, HEADER_HEIGHT),
                    Sense::hover(),
                );
                ui.painter().line_segment(
                    [
                        egui::pos2(header_rect.left(), header_rect.bottom() - 0.5),
                        egui::pos2(header_rect.right(), header_rect.bottom() - 0.5),
                    ],
                    Stroke::new(1.0, sep_color),
                );

                let mut col_x = header_rect.left();
                for &(col, col_w) in &active_cols {
                    let cell_rect = egui::Rect::from_min_size(
                        egui::pos2(col_x, header_rect.top()),
                        Vec2::new(col_w, HEADER_HEIGHT),
                    );
                    let inner_rect = cell_rect.shrink2(Vec2::new(8.0, 2.0));
                    let mut cell_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(inner_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    cell_ui.set_clip_rect(cell_rect);

                    let (label, sorted, right_aligned) = match col {
                        SortColumn::Name => (s.col_name, name_sort, false),
                        SortColumn::Size => (s.col_size, size_sort, true),
                        SortColumn::Modified => (
                            if compact {
                                s.col_modified_short
                            } else {
                                s.col_modified_long
                            },
                            modified_sort,
                            true,
                        ),
                        SortColumn::Created => (
                            if compact {
                                s.col_created_short
                            } else {
                                s.col_created_long
                            },
                            created_sort,
                            true,
                        ),
                        SortColumn::Kind => (s.col_kind, kind_sort, false),
                    };

                    if sort_header(
                        &mut cell_ui,
                        label,
                        sorted,
                        right_aligned,
                        columns,
                        options.lang,
                        &mut pending_columns,
                        &mut reset_widths,
                    ) {
                        sort_click = Some(col);
                    }

                    // Separador arrastrable en el borde derecho de cada columna.
                    let handle_x = cell_rect.right();
                    let handle_rect = egui::Rect::from_min_max(
                        egui::pos2(handle_x - 4.0, header_rect.top() + 2.0),
                        egui::pos2(handle_x + 4.0, header_rect.bottom() - 2.0),
                    );
                    let handle_id = ui.scope_id().with(("yex_col_resize", self.id, col));
                    let handle_resp = ui.interact(handle_rect, handle_id, Sense::click_and_drag());
                    let handle_resp = handle_resp.on_hover_cursor(CursorIcon::ResizeHorizontal);
                    let line_color = if handle_resp.dragged() || handle_resp.hovered() {
                        accent
                    } else {
                        sep_color.gamma_multiply(0.65)
                    };
                    ui.painter().line_segment(
                        [
                            egui::pos2(handle_x - 0.5, header_rect.top() + 5.0),
                            egui::pos2(handle_x - 0.5, header_rect.bottom() - 5.0),
                        ],
                        Stroke::new(if handle_resp.dragged() { 2.0 } else { 1.0 }, line_color),
                    );

                    if handle_resp.double_clicked() {
                        let autofit = autofit_column_width(
                            ui,
                            col,
                            visible,
                            entries,
                            options.hide_known_extensions,
                            options.lang,
                        );
                        set_column_width(&mut next_widths, col, autofit);
                        widths_changed = true;
                    } else if handle_resp.dragged() {
                        let delta_x = handle_resp.drag_delta().x;
                        if delta_x.abs() > 0.01 {
                            let base_w = if col == SortColumn::Name {
                                col_w
                            } else {
                                get_column_width(next_widths, col)
                            };
                            set_column_width(&mut next_widths, col, base_w + delta_x);
                            widths_changed = true;
                        }
                    }

                    col_x += col_w;
                }

                // --- Filas virtualizadas con los mismos anchos exactos ---
                let viewport_h = ui.available_height();
                measured_viewport_h = viewport_h;
                let total_content_h = visible.len() as f32 * row_height;
                let mut vscroll = egui::ScrollArea::vertical()
                    .id_salt(("yex_table_vscroll", self.id, search_active))
                    .auto_shrink([false, false]);
                if let Some(delta_y) = wheel_vertical_delta {
                    let next_y = clamp_scroll_offset(
                        current_scroll_y,
                        delta_y,
                        total_content_h,
                        viewport_h,
                    );
                    vscroll = vscroll.vertical_scroll_offset(next_y);
                } else if let Some(offset) = pending_scroll {
                    vscroll = vscroll.vertical_scroll_offset(offset.y);
                } else if scroll_to_top {
                    vscroll = vscroll.vertical_scroll_offset(0.0);
                } else if let Some(position) = selected_position {
                    let item_top = position as f32 * row_height;
                    let item_bottom = item_top + row_height;
                    let next = ensure_visible_offset(
                        current_scroll_y,
                        viewport_h,
                        total_content_h,
                        item_top,
                        item_bottom,
                    );
                    vscroll = vscroll.vertical_scroll_offset(next);
                }

                let vscroll_output =
                    vscroll.show_rows(ui, row_height, visible.len(), |ui, row_range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for visible_position in row_range {
                        let Some(entry) = visible
                            .get(visible_position)
                            .and_then(|&index| entries.get(index))
                        else {
                            continue;
                        };
                        let (row_rect, response) = ui.allocate_exact_size(
                            Vec2::new(total_table_w, row_height),
                            Sense::click_and_drag(),
                        );
                        let is_selected = selected.contains(&entry.path);
                        let fill = if is_selected {
                            Some(selection_fill)
                        } else if response.hovered() {
                            Some(hover_fill)
                        } else {
                            None
                        };
                        if let Some(fill) = fill {
                            ui.painter().rect_filled(
                                row_rect.shrink2(Vec2::new(2.0, 1.0)),
                                egui::CornerRadius::same(4),
                                fill,
                            );
                        }
                        if focus_position == Some(visible_position) {
                            let ring_color = if is_selected {
                                ui.visuals().selection.stroke.color
                            } else {
                                focus_accent
                            };
                            ui.painter().rect_stroke(
                                row_rect.shrink2(Vec2::new(2.0, 1.0)),
                                egui::CornerRadius::same(4),
                                Stroke::new(1.5, ring_color),
                                egui::StrokeKind::Inside,
                            );
                        }

                        let display_name = display_file_name(
                            &entry.name,
                            entry.is_dir,
                            options.hide_known_extensions,
                        );
                        let text_color = if is_selected {
                            ui.visuals().selection.stroke.color
                        } else {
                            ui.visuals().text_color()
                        };
                        let weak_color = if is_selected {
                            ui.visuals().selection.stroke.color.gamma_multiply(0.85)
                        } else {
                            ui.visuals().weak_text_color()
                        };

                        let mut x = row_rect.left();
                        for &(col, col_w) in &active_cols {
                            let cell_rect = egui::Rect::from_min_size(
                                egui::pos2(x, row_rect.top()),
                                Vec2::new(col_w, row_height),
                            );
                            let painter = ui.painter().with_clip_rect(cell_rect.shrink2(Vec2::new(6.0, 0.0)));
                            match col {
                                SortColumn::Name => {
                                    let icon_rect = egui::Rect::from_center_size(
                                        egui::pos2(cell_rect.left() + 16.0, cell_rect.center().y),
                                        Vec2::splat(16.0),
                                    );
                                    paint_entry_visual(
                                        ui.ctx(),
                                        &painter,
                                        icon_rect,
                                        entry,
                                        ui.visuals().dark_mode,
                                        thumbnails,
                                        false,
                                    );
                                    let text_left = cell_rect.left() + 30.0;
                                    let text_max_w = (cell_rect.right() - 8.0 - text_left).max(20.0);
                                    let name_clip = egui::Rect::from_min_max(
                                        egui::pos2(text_left, cell_rect.top()),
                                        egui::pos2(text_left + text_max_w, cell_rect.bottom()),
                                    );
                                    let name_painter = ui.painter().with_clip_rect(name_clip);
                                    if search_active
                                        && let Some(location) = &entry.relative_location
                                    {
                                        name_painter.text(
                                            egui::pos2(text_left, cell_rect.top() + 11.0),
                                            Align2::LEFT_CENTER,
                                            &display_name,
                                            FontId::proportional(13.0),
                                            text_color,
                                        );
                                        name_painter.text(
                                            egui::pos2(text_left, cell_rect.top() + 26.0),
                                            Align2::LEFT_CENTER,
                                            location,
                                            FontId::proportional(10.5),
                                            weak_color,
                                        );
                                    } else {
                                        name_painter.text(
                                            egui::pos2(text_left, cell_rect.center().y),
                                            Align2::LEFT_CENTER,
                                            &display_name,
                                            FontId::proportional(13.0),
                                            text_color,
                                        );
                                    }
                                }
                                SortColumn::Size => {
                                    let size_text = if entry.is_dir {
                                        "—".to_owned()
                                    } else {
                                        format_size(entry.size)
                                    };
                                    painter.text(
                                        egui::pos2(cell_rect.right() - 8.0, cell_rect.center().y),
                                        Align2::RIGHT_CENTER,
                                        size_text,
                                        FontId::monospace(12.0),
                                        if entry.is_dir { weak_color } else { text_color },
                                    );
                                }
                                SortColumn::Modified => {
                                    painter.text(
                                        egui::pos2(cell_rect.right() - 8.0, cell_rect.center().y),
                                        Align2::RIGHT_CENTER,
                                        format_optional_datetime(entry.modified),
                                        FontId::monospace(12.0),
                                        if entry.modified.is_some() {
                                            text_color
                                        } else {
                                            weak_color
                                        },
                                    );
                                }
                                SortColumn::Created => {
                                    painter.text(
                                        egui::pos2(cell_rect.right() - 8.0, cell_rect.center().y),
                                        Align2::RIGHT_CENTER,
                                        format_optional_datetime(entry.created),
                                        FontId::monospace(12.0),
                                        if entry.created.is_some() {
                                            text_color
                                        } else {
                                            weak_color
                                        },
                                    );
                                }
                                SortColumn::Kind => {
                                    painter.text(
                                        egui::pos2(cell_rect.left() + 8.0, cell_rect.center().y),
                                        Align2::LEFT_CENTER,
                                        entry_kind_label(entry, options.lang),
                                        FontId::proportional(12.5),
                                        text_color,
                                    );
                                }
                            }
                            x += col_w;
                        }

                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, &entry.name)
                        });
                        response
                            .clone()
                            .on_hover_text(entry.path.display().to_string());

                        if collect_marquee_rects {
                            item_rects.push((entry.path.clone(), row_rect));
                        }
                        if response.double_clicked() {
                            row_click = Some((visible_position, true, modifiers));
                        } else if response.clicked() {
                            row_click = Some((visible_position, false, modifiers));
                        }
                        if response.middle_clicked() && entry.is_dir {
                            context_action = Some(ContextAction::OpenNewTab {
                                path: entry.path.clone(),
                            });
                        }

                        let row_is_selected = selected.contains(&entry.path);
                        begin_drag_candidate(
                            ui,
                            &response,
                            &entry.path,
                            selected,
                            row_is_selected,
                            &mut *dnd,
                        );
                        if entry.is_dir {
                            register_drop_zone(
                                dnd.drop_target_state,
                                row_rect,
                                native_dnd::DropTargetKind::Folder(entry.path.clone()),
                            );
                            if folder_hover_matches(dnd.dnd_hover, &entry.path) {
                                paint_drop_target(
                                    &response.ctx.layer_painter(response.layer_id),
                                    row_rect,
                                );
                            }
                        }
                        if response.secondary_clicked() {
                            context_click = Some((visible_position, row_is_selected));
                        }

                        response.context_menu(|ui| {
                            if let Some(action) = entry_context_menu(
                                ui,
                                entry,
                                row_is_selected,
                                entries,
                                selected,
                                &current_dir,
                                options,
                            ) {
                                context_action = Some(action);
                                ui.close();
                            }
                        });
                    }
                });
                let scroll_y = vscroll_output.state.clamped_offset().y;
                (scroll_y, vscroll_output.inner_rect)
            });

        let (scroll_y, rows_viewport) = table_scroll.inner;
        let scroll_x = table_scroll
            .state
            .unclamped_offset()
            .x
            .clamp(0.0, max_scroll_x);
        self.last_scroll_offset.x = scroll_x;
        self.last_scroll_offset.y = scroll_y;
        self.view_layout = ViewLayoutMetrics {
            view_mode: ViewMode::Details,
            rows_per_page: ((measured_viewport_h / row_height).floor() as usize).max(1),
            ..ViewLayoutMetrics::default()
        };
        self.scroll_to_selected = false;
        let viewport_rect = rows_viewport.intersect(content_rect);
        let viewport_rect = if viewport_rect.width() > 0.0 && viewport_rect.height() > 0.0 {
            viewport_rect
        } else {
            rows_viewport
        };
        let viewport = MarqueeViewport {
            viewport_rect,
            scroll_offset: Vec2::new(0.0, scroll_y),
            content_size: Vec2::new(
                total_table_w,
                self.visible.len() as f32 * row_height,
            ),
            horizontal: false,
        };
        if let Some(frame) = self.begin_marquee_frame(
            ui,
            &viewport,
            &item_rects,
            content_rect.top() + HEADER_HEIGHT + 2.0,
        ) {
            let items_content = self.row_marquee_items_content(
                row_height,
                total_table_w,
                frame.selection_rect_content,
            );
            self.complete_marquee_frame(ui, &viewport, frame, &items_content);
        }

        if let Some(column) = sort_click {
            self.set_sort(column);
        }

        if let Some((position, was_selected)) = context_click
            && !was_selected
        {
            self.select_row(position, Modifiers::NONE);
        }

        if let Some((position, double_click, modifiers)) = row_click {
            if double_click {
                return self.activate_row(position);
            }
            self.select_row(position, modifiers);
        }

        if let Some(action) = context_action {
            return Some(TabAction::Context(action));
        }
        if reset_widths {
            return Some(TabAction::ResetColumnWidths);
        }
        if widths_changed {
            return Some(TabAction::SetColumnWidths(next_widths.clamped()));
        }
        if let Some(columns) = pending_columns {
            return Some(TabAction::SetColumns(columns));
        }

        None
    }

    /// Vista compacta multi-columna sin miniaturas con flujo vertical por columnas
    /// (similar a la vista *Lista* de Windows Explorer).
    pub(crate) fn show_list(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
        dnd: &mut NativeDndUi<'_>,
    ) -> Option<TabAction> {
        advance_drag_candidate(ui, &mut *dnd);
        const LIST_ROW_HEIGHT: f32 = 24.0;
        const LIST_COL_WIDTH: f32 = 224.0;
        const LIST_COL_GAP: f32 = 6.0;

        let search_active = self.search.active;
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);
        if scroll_to_top {
            self.last_scroll_offset = Vec2::ZERO;
        }
        let pending_scroll = self.pending_marquee_scroll.take();
        if let Some(offset) = pending_scroll {
            self.last_scroll_offset.x = offset.x;
        }
        let current_scroll_x = self.last_scroll_offset.x;
        let mut row_click: Option<(usize, bool, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut context_action: Option<ContextAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let current_dir = self.current_dir().map(Path::to_path_buf)?;
        let content_rect = ui.available_rect_before_wrap();
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let avail_h = (content_rect.height() - 16.0).max(LIST_ROW_HEIGHT);
        let rows_per_col = ((avail_h / LIST_ROW_HEIGHT).floor() as usize).max(1);
        let col_width = LIST_COL_WIDTH.min((content_rect.width() - 12.0).max(140.0));
        let col_stride = col_width + LIST_COL_GAP;
        let visible_cols = ((content_rect.width() / col_stride).floor() as usize).max(1);
        self.view_layout = ViewLayoutMetrics {
            view_mode: ViewMode::List,
            rows_per_col,
            visible_cols,
            ..ViewLayoutMetrics::default()
        };
        let selected = &self.selected;
        let entries = if search_active {
            &self.search.results
        } else {
            &self.entries
        };
        let focus_position = self.focus_index;
        let total_cols = self.visible.len().div_ceil(rows_per_col).max(1);
        let total_content_w = (total_cols as f32 * col_stride - LIST_COL_GAP).max(0.0);
        let total_width = total_content_w.max(content_rect.width());
        let total_height = rows_per_col as f32 * LIST_ROW_HEIGHT;

        let selected_col = if self.scroll_to_selected {
            self.focus_visible_position()
                .map(|position| position / rows_per_col)
        } else {
            None
        };
        let max_scroll_x = (total_content_w - content_rect.width()).max(0.0);

        let mut scroll = egui::ScrollArea::horizontal()
            .id_salt(("yex_list_multi", self.id, search_active))
            .auto_shrink([false, false]);
        if let Some(offset) = pending_scroll {
            scroll = scroll.horizontal_scroll_offset(offset.x);
        } else if scroll_to_top {
            scroll = scroll.horizontal_scroll_offset(0.0);
        } else if let Some(col) = selected_col {
            let col_left = col as f32 * col_stride;
            let col_right = col_left + col_width;
            let next = ensure_visible_offset(
                current_scroll_x,
                content_rect.width(),
                total_content_w,
                col_left,
                col_right,
            );
            scroll = scroll.horizontal_scroll_offset(next);
        } else {
            let wheel_delta = ui.input(|input| input.smooth_scroll_delta);
            let pointer_over_content = ui.input(|input| {
                input
                    .pointer
                    .hover_pos()
                    .is_some_and(|pos| content_rect.contains(pos))
            });
            let has_wheel_event = wheel_delta.x.abs() > 0.0 || wheel_delta.y.abs() > 0.0;
            if pointer_over_content && has_wheel_event {
                let resolved = resolve_wheel_scroll_delta(
                    ViewMode::List,
                    wheel_delta,
                    modifiers.ctrl,
                    modifiers.shift,
                );
                if modifiers.ctrl {
                    scroll = scroll.horizontal_scroll_offset(current_scroll_x);
                    ui.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
                } else if resolved.dx.abs() > 0.0 {
                    let next_x = (current_scroll_x + resolved.dx).clamp(0.0, max_scroll_x);
                    scroll = scroll.horizontal_scroll_offset(next_x);
                    ui.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
                }
            }
        }

        let scroll_output = scroll.show_viewport(ui, |ui, viewport| {
            let (area_rect, _) =
                ui.allocate_exact_size(Vec2::new(total_width, total_height), Sense::hover());
            let first_col = ((viewport.min.x / col_stride).floor().max(0.0) as usize)
                .min(total_cols.saturating_sub(1));
            let last_col = (((viewport.max.x / col_stride).ceil().max(0.0) as usize) + 1)
                .min(total_cols);
            let font_id = FontId::proportional(13.0);

            for col in first_col..last_col {
                for row in 0..rows_per_col {
                    let position = col * rows_per_col + row;
                    let Some(entry) = self
                        .visible
                        .get(position)
                        .and_then(|&index| entries.get(index))
                    else {
                        break;
                    };
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(
                            area_rect.left() + col as f32 * col_stride,
                            area_rect.top() + row as f32 * LIST_ROW_HEIGHT,
                        ),
                        Vec2::new(col_width, LIST_ROW_HEIGHT),
                    );
                    let id = ui.scope_id().with(("yex_list_item", self.id, position));
                    let response = ui.interact(rect, id, Sense::click_and_drag());
                    let is_selected = selected.contains(&entry.path);
                    let visuals = ui.visuals();
                    let painter = ui.painter().with_clip_rect(rect);

                    if is_selected {
                        painter.rect_filled(
                            rect,
                            egui::CornerRadius::same(4),
                            visuals.selection.bg_fill,
                        );
                    } else if response.hovered() {
                        painter.rect_filled(
                            rect,
                            egui::CornerRadius::same(4),
                            visuals.widgets.hovered.weak_bg_fill,
                        );
                    }
                    if focus_position == Some(position) {
                        let ring_color = if is_selected {
                            visuals.selection.stroke.color
                        } else {
                            visuals.hyperlink_color
                        };
                        painter.rect_stroke(
                            rect.shrink(1.0),
                            egui::CornerRadius::same(4),
                            Stroke::new(1.5, ring_color),
                            egui::StrokeKind::Inside,
                        );
                    }

                    let color = if is_selected {
                        visuals.selection.stroke.color
                    } else {
                        visuals.text_color()
                    };
                    let icon_rect = egui::Rect::from_center_size(
                        egui::pos2(rect.left() + 14.0, rect.center().y),
                        Vec2::splat(16.0),
                    );
                    paint_entry_visual(
                        ui.ctx(),
                        &painter,
                        icon_rect,
                        entry,
                        ui.visuals().dark_mode,
                        thumbnails,
                        false,
                    );

                    let display_name =
                        display_file_name(&entry.name, entry.is_dir, options.hide_known_extensions);
                    let name_left = rect.left() + 28.0;
                    let name_max_w = (rect.right() - 6.0 - name_left).max(20.0);
                    let truncated = truncate_single_line(&display_name, name_max_w, |text| {
                        ui.fonts_mut(|fonts| {
                            fonts
                                .layout_no_wrap(text.to_owned(), font_id.clone(), color)
                                .size()
                                .x
                        })
                    });
                    painter.text(
                        egui::pos2(name_left, rect.center().y),
                        Align2::LEFT_CENTER,
                        truncated,
                        font_id.clone(),
                        color,
                    );

                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &entry.name)
                    });
                    let row_is_selected = selected.contains(&entry.path);
                    response
                        .clone()
                        .on_hover_text(entry.path.display().to_string());
                    if response.double_clicked() {
                        row_click = Some((position, true, modifiers));
                    } else if response.clicked() {
                        row_click = Some((position, false, modifiers));
                    }
                    if response.middle_clicked() && entry.is_dir {
                        context_action = Some(ContextAction::OpenNewTab {
                            path: entry.path.clone(),
                        });
                    }
                    begin_drag_candidate(
                        ui,
                        &response,
                        &entry.path,
                        selected,
                        row_is_selected,
                        &mut *dnd,
                    );
                    if entry.is_dir {
                        register_drop_zone(
                            dnd.drop_target_state,
                            rect,
                            native_dnd::DropTargetKind::Folder(entry.path.clone()),
                        );
                        if folder_hover_matches(dnd.dnd_hover, &entry.path) {
                            paint_drop_target(ui.painter(), rect);
                        }
                    }
                    if response.secondary_clicked() {
                        context_click = Some((position, row_is_selected));
                    }
                    response.context_menu(|ui| {
                        if let Some(action) = entry_context_menu(
                            ui,
                            entry,
                            row_is_selected,
                            entries,
                            selected,
                            &current_dir,
                            options,
                        ) {
                            context_action = Some(action);
                            ui.close();
                        }
                    });

                    item_rects.push((entry.path.clone(), rect));
                }
            }
        });

        let scroll_x = scroll_output
            .state
            .unclamped_offset()
            .x
            .clamp(0.0, max_scroll_x);
        self.last_scroll_offset.x = scroll_x;
        self.scroll_to_selected = false;
        let viewport = MarqueeViewport {
            viewport_rect: scroll_output.inner_rect,
            scroll_offset: Vec2::new(scroll_x, 0.0),
            content_size: Vec2::new(total_content_w, total_height),
            horizontal: true,
        };
        if let Some(frame) =
            self.begin_marquee_frame(ui, &viewport, &item_rects, content_rect.top())
        {
            let items_content = self.list_marquee_items_content(
                rows_per_col,
                col_width,
                col_stride,
                LIST_ROW_HEIGHT,
                frame.selection_rect_content,
            );
            self.complete_marquee_frame(ui, &viewport, frame, &items_content);
        }

        if let Some((position, was_selected)) = context_click
            && !was_selected
        {
            self.select_row(position, Modifiers::NONE);
        }
        if let Some((position, double_click, modifiers)) = row_click {
            if double_click {
                return self.activate_row(position);
            }
            self.select_row(position, modifiers);
        }
        if let Some(action) = context_action {
            return Some(TabAction::Context(action));
        }
        None
    }

    pub(crate) fn show_icons(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
        mode: ViewMode,
        dnd: &mut NativeDndUi<'_>,
    ) -> Option<TabAction> {
        advance_drag_candidate(ui, &mut *dnd);
        let search_active = self.search.active;
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);
        if scroll_to_top {
            self.last_scroll_offset = Vec2::ZERO;
        }
        let pending_scroll = self.pending_marquee_scroll.take();
        if let Some(offset) = pending_scroll {
            self.last_scroll_offset.y = offset.y;
        }
        let current_scroll_y = self.last_scroll_offset.y;
        let mut row_click: Option<(usize, bool, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut context_action: Option<ContextAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let current_dir = self.current_dir().map(Path::to_path_buf)?;

        let metrics = icon_view_metrics(mode);
        let spacing = 8.0;
        let cell_width = metrics.cell_width;
        let cell_height = metrics.cell_height;
        let row_height = cell_height + spacing;
        let available = (ui.available_width() - 18.0).max(cell_width);
        let columns = (((available + spacing) / (cell_width + spacing)).floor() as usize).max(1);
        let content_rect = ui.available_rect_before_wrap();
        let visible_rows = ((content_rect.height() / row_height).floor() as usize).max(1);
        self.view_layout = ViewLayoutMetrics {
            view_mode: mode,
            cols_per_row: columns.max(1),
            visible_rows,
            ..ViewLayoutMetrics::default()
        };
        let selected = &self.selected;
        let entries = if search_active {
            &self.search.results
        } else {
            &self.entries
        };
        let focus_position = self.focus_index;
        let total_rows = self.visible.len().div_ceil(columns);
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let name_font = FontId::proportional(12.5);
        let line_height = 15.5;

        let selected_row = if self.scroll_to_selected {
            self.focus_visible_position()
                .map(|position| position / columns)
        } else {
            None
        };

        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("yex_icons", self.id, search_active, mode as u8))
            .auto_shrink([false, false]);
        if let Some(offset) = pending_scroll {
            scroll = scroll.vertical_scroll_offset(offset.y);
        } else if scroll_to_top {
            scroll = scroll.vertical_scroll_offset(0.0);
        } else if let Some(row) = selected_row {
            let row_top = row as f32 * row_height;
            let row_bottom = row_top + cell_height;
            let total_content_h = total_rows as f32 * row_height;
            let next = ensure_visible_offset(
                current_scroll_y,
                content_rect.height(),
                total_content_h,
                row_top,
                row_bottom,
            );
            scroll = scroll.vertical_scroll_offset(next);
        }

        let scroll_output = scroll.show_rows(ui, row_height, total_rows, |ui, row_range| {
            // Prefetch acotado al viewport + un pequeño margen de scroll (1 fila arriba, 2 abajo).
            let prefetch_start = row_range.start.saturating_sub(1);
            let prefetch_end = (row_range.end + 2).min(total_rows);
            for pref_row in prefetch_start..prefetch_end {
                if row_range.contains(&pref_row) {
                    continue;
                }
                for col in 0..columns {
                    let pos = pref_row * columns + col;
                    if let Some(entry) = self
                        .visible
                        .get(pos)
                        .and_then(|&index| entries.get(index))
                        && !entry.is_dir
                        && thumbnails::is_thumbnailable(&entry.name)
                    {
                        thumbnails.request(ui.ctx(), &entry.path, metrics.thumb_request_size);
                    }
                }
            }

            for row in row_range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = spacing;
                    for column in 0..columns {
                        let position = row * columns + column;
                        let Some(entry) = self
                            .visible
                            .get(position)
                            .and_then(|&index| entries.get(index))
                        else {
                            break;
                        };
                        let (rect, response) = ui.allocate_exact_size(
                            Vec2::new(cell_width, cell_height),
                            Sense::click_and_drag(),
                        );
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }

                        let is_selected = selected.contains(&entry.path);
                        let visuals = ui.visuals();
                        let painter = ui.painter().with_clip_rect(rect);
                        if is_selected {
                            painter.rect_filled(
                                rect,
                                egui::CornerRadius::same(6),
                                visuals.selection.bg_fill,
                            );
                        } else if response.hovered() {
                            painter.rect_filled(
                                rect,
                                egui::CornerRadius::same(6),
                                visuals.widgets.hovered.weak_bg_fill,
                            );
                        }
                        if focus_position == Some(position) {
                            let ring_color = if is_selected {
                                visuals.selection.stroke.color
                            } else {
                                visuals.hyperlink_color
                            };
                            painter.rect_stroke(
                                rect.shrink(1.0),
                                egui::CornerRadius::same(6),
                                Stroke::new(1.5, ring_color),
                                egui::StrokeKind::Inside,
                            );
                        }

                        let color = if is_selected {
                            visuals.selection.stroke.color
                        } else {
                            visuals.text_color()
                        };
                        let display_name = display_file_name(
                            &entry.name,
                            entry.is_dir,
                            options.hide_known_extensions,
                        );

                        let thumb_area = egui::Rect::from_center_size(
                            egui::pos2(
                                rect.center().x,
                                rect.top() + metrics.top_pad + metrics.thumb_box * 0.5,
                            ),
                            Vec2::splat(metrics.thumb_box),
                        );
                        let mut painted_thumbnail = false;
                        let mut painted_rect = thumb_area;
                        if !entry.is_dir && thumbnails::is_thumbnailable(&entry.name) {
                            thumbnails.request(ui.ctx(), &entry.path, metrics.thumb_request_size);
                            if let Some(texture) =
                                thumbnails.texture(&entry.path, metrics.thumb_request_size)
                            {
                                let texture_size = texture.resolution_vec2();
                                let scale = (thumb_area.width() / texture_size.x.max(1.0))
                                    .min(thumb_area.height() / texture_size.y.max(1.0));
                                let image_rect = egui::Rect::from_center_size(
                                    thumb_area.center(),
                                    texture_size * scale,
                                );
                                painter.image(
                                    texture.id(),
                                    image_rect,
                                    egui::Rect::from_min_max(
                                        egui::pos2(0.0, 0.0),
                                        egui::pos2(1.0, 1.0),
                                    ),
                                    Color32::WHITE,
                                );
                                painted_thumbnail = true;
                                painted_rect = image_rect;
                            }
                        }
                        if !painted_thumbnail {
                            paint_entry_visual(
                                ui.ctx(),
                                &painter,
                                egui::Rect::from_center_size(
                                    thumb_area.center(),
                                    Vec2::splat(metrics.fallback_icon),
                                ),
                                entry,
                                visuals.dark_mode,
                                thumbnails,
                                true,
                            );
                        }
                        if !entry.is_dir && thumbnails::is_video_extension(&entry.name) {
                            paint_video_badge(&painter, painted_rect);
                        }

                        // Altura fija para exactamente 2 líneas centradas con elipsis (`…`), sin texto de tamaño.
                        let name_top = thumb_area.bottom() + 6.0;
                        let name_max_w = (rect.width() - 10.0).max(24.0);
                        let lines = wrap_two_lines_with_ellipsis(&display_name, name_max_w, |text| {
                            ui.fonts_mut(|fonts| {
                                fonts
                                    .layout_no_wrap(text.to_owned(), name_font.clone(), color)
                                    .size()
                                    .x
                            })
                        });
                        for (line_idx, line) in lines.iter().enumerate() {
                            let y = name_top + (line_idx as f32 + 0.5) * line_height;
                            painter.text(
                                egui::pos2(rect.center().x, y),
                                Align2::CENTER_CENTER,
                                line,
                                name_font.clone(),
                                color,
                            );
                        }

                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, &entry.name)
                        });
                        let row_is_selected = selected.contains(&entry.path);
                        let tooltip = if entry.is_dir {
                            format!("{}\n{}", entry.name, options.lang.strings().kind_folder)
                        } else {
                            format!("{}\n{}", entry.name, format_size(entry.size))
                        };
                        response.clone().on_hover_text(tooltip);

                        begin_drag_candidate(
                            ui,
                            &response,
                            &entry.path,
                            selected,
                            row_is_selected,
                            &mut *dnd,
                        );
                        if entry.is_dir {
                            register_drop_zone(
                                dnd.drop_target_state,
                                rect,
                                native_dnd::DropTargetKind::Folder(entry.path.clone()),
                            );
                            if folder_hover_matches(dnd.dnd_hover, &entry.path) {
                                paint_drop_target(ui.painter(), rect);
                            }
                        }
                        if response.double_clicked() {
                            row_click = Some((position, true, modifiers));
                        } else if response.clicked() {
                            row_click = Some((position, false, modifiers));
                        }
                        if response.middle_clicked() && entry.is_dir {
                            context_action = Some(ContextAction::OpenNewTab {
                                path: entry.path.clone(),
                            });
                        }
                        if response.secondary_clicked() {
                            context_click = Some((position, row_is_selected));
                        }
                        response.context_menu(|ui| {
                            if let Some(action) = entry_context_menu(
                                ui,
                                entry,
                                row_is_selected,
                                entries,
                                selected,
                                &current_dir,
                                options,
                            ) {
                                context_action = Some(action);
                                ui.close();
                            }
                        });

                        item_rects.push((entry.path.clone(), rect));
                    }
                });
            }
        });

        let scroll_y = scroll_output.state.clamped_offset().y;
        self.last_scroll_offset.y = scroll_y;
        self.scroll_to_selected = false;
        let total_content_w =
            columns as f32 * cell_width + columns.saturating_sub(1) as f32 * spacing;
        let total_content_h = total_rows as f32 * row_height;
        let viewport = MarqueeViewport {
            viewport_rect: scroll_output.inner_rect,
            scroll_offset: Vec2::new(0.0, scroll_y),
            content_size: Vec2::new(total_content_w, total_content_h),
            horizontal: false,
        };
        if let Some(frame) =
            self.begin_marquee_frame(ui, &viewport, &item_rects, content_rect.top())
        {
            let items_content = self.icon_marquee_items_content(
                columns,
                cell_width,
                cell_height,
                spacing,
                frame.selection_rect_content,
            );
            self.complete_marquee_frame(ui, &viewport, frame, &items_content);
        }

        if let Some((position, was_selected)) = context_click
            && !was_selected
        {
            self.select_row(position, Modifiers::NONE);
        }
        if let Some((position, double_click, modifiers)) = row_click {
            if double_click {
                return self.activate_row(position);
            }
            self.select_row(position, modifiers);
        }
        if let Some(action) = context_action {
            return Some(TabAction::Context(action));
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn handle_marquee(
        &mut self,
        ui: &egui::Ui,
        content_rect: egui::Rect,
        items: &[(PathBuf, egui::Rect)],
        header_bottom: f32,
    ) {
        let viewport = MarqueeViewport {
            viewport_rect: content_rect,
            scroll_offset: Vec2::ZERO,
            content_size: content_rect.size(),
            horizontal: false,
        };
        if let Some(frame) = self.begin_marquee_frame(ui, &viewport, items, header_bottom) {
            self.complete_marquee_frame(ui, &viewport, frame, items);
        }
    }

    fn begin_marquee_frame(
        &mut self,
        ui: &egui::Ui,
        viewport: &MarqueeViewport,
        rendered_items: &[(PathBuf, egui::Rect)],
        header_bottom: f32,
    ) -> Option<MarqueeFrame> {
        let (pressed, down, released, pointer_pos, modifiers, dt) = ui.input(|input| {
            (
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.pointer.primary_released(),
                input
                    .pointer
                    .interact_pos()
                    .or_else(|| input.pointer.latest_pos()),
                input.modifiers,
                input.stable_dt,
            )
        });

        if self.marquee.is_none() {
            self.pending_marquee_scroll = None;
        }

        if self.marquee.is_none()
            && pressed
            && let Some(pos) = pointer_pos
            && let Some(activation_rect) = marquee_activation_rect(viewport, header_bottom)
            && activation_rect.contains(pos)
            && !rendered_items.iter().any(|(_, rect)| rect.contains(pos))
            && ui
                .ctx()
                .layer_id_at(pos)
                .is_none_or(|layer| layer == ui.layer_id())
        {
            let mode = if modifiers.ctrl {
                MarqueeMode::Toggle
            } else if modifiers.shift {
                MarqueeMode::Add
            } else {
                MarqueeMode::Replace
            };
            let start_content =
                screen_to_content(pos, viewport.viewport_rect.min, viewport.scroll_offset);
            self.marquee = Some(Marquee {
                start_content,
                current_content: start_content,
                start_screen: pos,
                dragging: false,
                mode,
                base: self.selected.clone(),
            });
        }

        self.marquee.as_ref()?;

        let mut dragging = false;
        let mut mode = MarqueeMode::Replace;
        let mut selection_rect_content = None;

        if let Some(marquee) = self.marquee.as_mut() {
            if let Some(pos) = pointer_pos {
                marquee.current_content =
                    screen_to_content(pos, viewport.viewport_rect.min, viewport.scroll_offset);
                if marquee.start_screen.distance(pos) >= 4.0 {
                    marquee.dragging = true;
                }
            }

            if marquee.dragging
                && down
                && let Some(pos) = pointer_pos
                && let Some(next_scroll) = compute_marquee_autoscroll(
                    pos,
                    viewport.viewport_rect,
                    viewport.scroll_offset,
                    viewport.content_size,
                    viewport.horizontal,
                    dt,
                )
            {
                self.pending_marquee_scroll = Some(next_scroll);
                marquee.current_content =
                    screen_to_content(pos, viewport.viewport_rect.min, next_scroll);
                ui.ctx().request_repaint();
            }

            dragging = marquee.dragging;
            mode = marquee.mode;
            if dragging {
                selection_rect_content = Some(egui::Rect::from_two_pos(
                    marquee.start_content,
                    marquee.current_content,
                ));
            }
        }

        let release = released || !down;
        if dragging {
            return selection_rect_content.map(|selection_rect_content| MarqueeFrame {
                selection_rect_content,
                release,
            });
        }

        if release {
            if matches!(mode, MarqueeMode::Replace) {
                self.selected.clear();
                self.anchor = None;
                self.focus_index = None;
                self.selection_anchor = None;
            }
            self.marquee = None;
            self.pending_marquee_scroll = None;
        }
        None
    }

    fn complete_marquee_frame(
        &mut self,
        ui: &egui::Ui,
        viewport: &MarqueeViewport,
        frame: MarqueeFrame,
        items_content: &[(PathBuf, egui::Rect)],
    ) {
        let Some(marquee) = self.marquee.take() else {
            return;
        };
        let selection = marquee_selection_with_mode(
            marquee.mode,
            &marquee.base,
            items_content,
            frame.selection_rect_content,
        );
        self.anchor = items_content
            .iter()
            .find(|(path, rect)| {
                rect.intersects(frame.selection_rect_content) && selection.contains(path)
            })
            .map(|(path, _)| path.clone());
        self.selected = selection;
        let anchor_position = self
            .anchor
            .as_deref()
            .and_then(|anchor| self.visible_position_for_key(anchor));
        self.focus_index = anchor_position;
        self.selection_anchor = anchor_position;

        let selection_rect_screen = egui::Rect::from_min_max(
            content_to_screen(
                frame.selection_rect_content.min,
                viewport.viewport_rect.min,
                viewport.scroll_offset,
            ),
            content_to_screen(
                frame.selection_rect_content.max,
                viewport.viewport_rect.min,
                viewport.scroll_offset,
            ),
        );
        let visuals = ui.visuals();
        let fill_base = visuals.selection.bg_fill;
        let fill = Color32::from_rgba_unmultiplied(fill_base.r(), fill_base.g(), fill_base.b(), 46);
        let painter = ui.painter().with_clip_rect(viewport.viewport_rect);
        painter.rect_filled(selection_rect_screen, egui::CornerRadius::ZERO, fill);
        painter.rect_stroke(
            selection_rect_screen,
            egui::CornerRadius::ZERO,
            Stroke::new(1.0, visuals.hyperlink_color),
            egui::StrokeKind::Inside,
        );

        if frame.release {
            self.pending_marquee_scroll = None;
        } else {
            self.marquee = Some(marquee);
        }
    }

    fn row_marquee_items_content(
        &self,
        row_height: f32,
        content_width: f32,
        selection_rect: egui::Rect,
    ) -> Vec<(PathBuf, egui::Rect)> {
        if self.visible.is_empty() || row_height <= 0.0 {
            return Vec::new();
        }
        let total_height = self.visible.len() as f32 * row_height;
        if selection_rect.max.y < 0.0 || selection_rect.min.y > total_height {
            return Vec::new();
        }
        let start = ((selection_rect.min.y.max(0.0) / row_height).floor() as usize)
            .saturating_sub(1);
        let end = (((selection_rect.max.y.max(0.0) / row_height).ceil() as usize)
            .saturating_add(1))
        .min(self.visible.len());
        let mut items = Vec::with_capacity(end.saturating_sub(start));
        for position in start..end {
            let Some(&index) = self.visible.get(position) else {
                break;
            };
            let Some(key) = self.item_key_at(index).cloned() else {
                continue;
            };
            let rect = egui::Rect::from_min_size(
                egui::pos2(0.0, position as f32 * row_height),
                egui::vec2(content_width, row_height),
            );
            if rect.intersects(selection_rect) {
                items.push((key, rect));
            }
        }
        items
    }

    fn list_marquee_items_content(
        &self,
        rows_per_col: usize,
        col_width: f32,
        col_stride: f32,
        row_height: f32,
        selection_rect: egui::Rect,
    ) -> Vec<(PathBuf, egui::Rect)> {
        if self.visible.is_empty()
            || rows_per_col == 0
            || col_width <= 0.0
            || col_stride <= 0.0
            || row_height <= 0.0
        {
            return Vec::new();
        }
        let total_cols = self.visible.len().div_ceil(rows_per_col).max(1);
        if selection_rect.max.x < 0.0 || selection_rect.max.y < 0.0 {
            return Vec::new();
        }
        let start_col = ((selection_rect.min.x.max(0.0) / col_stride).floor() as usize)
            .saturating_sub(1)
            .min(total_cols);
        let end_col = (((selection_rect.max.x.max(0.0) / col_stride).ceil() as usize)
            .saturating_add(1))
        .min(total_cols);
        let start_row = ((selection_rect.min.y.max(0.0) / row_height).floor() as usize)
            .saturating_sub(1)
            .min(rows_per_col);
        let end_row = (((selection_rect.max.y.max(0.0) / row_height).ceil() as usize)
            .saturating_add(1))
        .min(rows_per_col);
        let mut items = Vec::new();
        for col in start_col..end_col {
            for row in start_row..end_row {
                let position = col * rows_per_col + row;
                if position >= self.visible.len() {
                    break;
                }
                let rect = egui::Rect::from_min_size(
                    egui::pos2(col as f32 * col_stride, row as f32 * row_height),
                    egui::vec2(col_width, row_height),
                );
                if !rect.intersects(selection_rect) {
                    continue;
                }
                let Some(&index) = self.visible.get(position) else {
                    break;
                };
                let Some(key) = self.item_key_at(index).cloned() else {
                    continue;
                };
                items.push((key, rect));
            }
        }
        items
    }

    fn icon_marquee_items_content(
        &self,
        columns: usize,
        cell_width: f32,
        cell_height: f32,
        spacing: f32,
        selection_rect: egui::Rect,
    ) -> Vec<(PathBuf, egui::Rect)> {
        if self.visible.is_empty()
            || columns == 0
            || cell_width <= 0.0
            || cell_height <= 0.0
            || spacing < 0.0
        {
            return Vec::new();
        }
        let col_stride = cell_width + spacing;
        let row_stride = cell_height + spacing;
        let total_rows = self.visible.len().div_ceil(columns);
        if selection_rect.max.x < 0.0 || selection_rect.max.y < 0.0 {
            return Vec::new();
        }
        let start_row = ((selection_rect.min.y.max(0.0) / row_stride).floor() as usize)
            .saturating_sub(1)
            .min(total_rows);
        let end_row = (((selection_rect.max.y.max(0.0) / row_stride).ceil() as usize)
            .saturating_add(1))
        .min(total_rows);
        let start_col = ((selection_rect.min.x.max(0.0) / col_stride).floor() as usize)
            .saturating_sub(1)
            .min(columns);
        let end_col = (((selection_rect.max.x.max(0.0) / col_stride).ceil() as usize)
            .saturating_add(1))
        .min(columns);
        let mut items = Vec::new();
        for row in start_row..end_row {
            for col in start_col..end_col {
                let position = row * columns + col;
                if position >= self.visible.len() {
                    break;
                }
                let rect = egui::Rect::from_min_size(
                    egui::pos2(col as f32 * col_stride, row as f32 * row_stride),
                    egui::vec2(cell_width, cell_height),
                );
                if !rect.intersects(selection_rect) {
                    continue;
                }
                let Some(&index) = self.visible.get(position) else {
                    break;
                };
                let Some(key) = self.item_key_at(index).cloned() else {
                    continue;
                };
                items.push((key, rect));
            }
        }
        items
    }
}

fn marquee_activation_rect(viewport: &MarqueeViewport, header_bottom: f32) -> Option<egui::Rect> {
    let mut rect = viewport.viewport_rect;
    rect.min.y = rect.min.y.max(header_bottom);
    if viewport.horizontal {
        rect.max.y = (rect.max.y - 16.0).max(rect.min.y);
    } else {
        rect.max.x = (rect.max.x - 18.0).max(rect.min.x);
    }
    (rect.width() > 0.0 && rect.height() > 0.0).then_some(rect)
}

pub(crate) fn pinned_key(path: &Path) -> String {
    path_key(path).to_lowercase()
}

pub(crate) fn display_file_name(name: &str, is_dir: bool, hide_known_extensions: bool) -> String {
    if is_dir || !hide_known_extensions {
        return name.to_owned();
    }

    let Some((stem, extension)) = name.rsplit_once('.') else {
        return name.to_owned();
    };
    if stem.is_empty() || !is_known_extension(extension) {
        return name.to_owned();
    }

    stem.to_owned()
}

fn is_known_extension(extension: &str) -> bool {
    const KNOWN: &[&str] = &[
        "txt", "log", "md", "rtf", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv",
        "json", "toml", "yaml", "yml", "xml", "html", "htm", "css", "js", "ts", "jsx", "tsx", "rs",
        "py", "c", "h", "cpp", "hpp", "cs", "java", "go", "php", "sql", "sh", "bat", "ps1", "png",
        "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico", "tif", "tiff", "mp3", "wav", "flac",
        "ogg", "m4a", "aac", "wma", "mp4", "mkv", "avi", "mov", "webm", "wmv", "m4v", "zip", "rar",
        "7z", "tar", "gz", "bz2", "xz", "iso", "exe", "msi", "com", "lnk",
    ];

    KNOWN
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
}

#[derive(Clone, Copy, Debug)]
struct IconViewMetrics {
    cell_width: f32,
    cell_height: f32,
    thumb_box: f32,
    fallback_icon: f32,
    top_pad: f32,
    thumb_request_size: u32,
}

fn icon_view_metrics(mode: ViewMode) -> IconViewMetrics {
    let thumb_request_size = mode.thumbnail_size().unwrap_or(96);
    match mode {
        ViewMode::SmallIcons => IconViewMetrics {
            cell_width: 112.0,
            cell_height: 122.0,
            thumb_box: 72.0,
            fallback_icon: 48.0,
            top_pad: 8.0,
            thumb_request_size,
        },
        ViewMode::LargeIcons => IconViewMetrics {
            cell_width: 168.0,
            cell_height: 188.0,
            thumb_box: 136.0,
            fallback_icon: 64.0,
            top_pad: 10.0,
            thumb_request_size,
        },
        ViewMode::GiantIcons => IconViewMetrics {
            cell_width: 236.0,
            cell_height: 260.0,
            thumb_box: 208.0,
            fallback_icon: 80.0,
            top_pad: 10.0,
            thumb_request_size,
        },
        ViewMode::Details | ViewMode::List => IconViewMetrics {
            cell_width: 112.0,
            cell_height: 122.0,
            thumb_box: 72.0,
            fallback_icon: 48.0,
            top_pad: 8.0,
            thumb_request_size,
        },
    }
}

/// Dibuja un distintivo discreto de vídeo (botón play) en la esquina inferior derecha.
fn paint_video_badge(painter: &egui::Painter, rect: egui::Rect) {
    let badge_size = (rect.width().min(rect.height()) * 0.24).clamp(16.0, 26.0);
    let center = egui::pos2(
        rect.right() - badge_size * 0.55 - 3.0,
        rect.bottom() - badge_size * 0.55 - 3.0,
    );
    let radius = badge_size * 0.5;
    painter.circle_filled(center, radius, Color32::from_rgba_unmultiplied(15, 18, 24, 200));
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 160)),
    );
    let tri_r = radius * 0.44;
    let points = vec![
        egui::pos2(center.x - tri_r * 0.55, center.y - tri_r * 0.85),
        egui::pos2(center.x - tri_r * 0.55, center.y + tri_r * 0.85),
        egui::pos2(center.x + tri_r * 0.95, center.y),
    ];
    painter.add(egui::Shape::convex_polygon(
        points,
        Color32::WHITE,
        Stroke::NONE,
    ));
}

fn truncate_single_line(text: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let ellipsis = "…";
    let mut best = String::new();
    for (byte_idx, ch) in text.char_indices() {
        let end = byte_idx + ch.len_utf8();
        let candidate = format!("{}{ellipsis}", &text[..end]);
        if measure(&candidate) <= max_width {
            best = candidate;
        } else {
            break;
        }
    }
    if best.is_empty() {
        ellipsis.to_owned()
    } else {
        best
    }
}

/// Divide un nombre en 1 o 2 líneas centradas que quepan en `max_width`; si excede
/// 2 líneas, recorta la segunda línea limpiamente con puntos suspensivos (`…`).
pub(crate) fn wrap_two_lines_with_ellipsis(
    text: &str,
    max_width: f32,
    measure: impl Fn(&str) -> f32,
) -> Vec<String> {
    if text.is_empty() || measure(text) <= max_width {
        return vec![text.to_owned()];
    }

    // Línea 1: buscamos el mayor prefijo que quepa en `max_width`.
    let mut split_byte = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        let end = byte_idx + ch.len_utf8();
        if measure(&text[..end]) <= max_width {
            split_byte = end;
        } else {
            break;
        }
    }
    if split_byte == 0 {
        // Incluso el primer carácter excede `max_width`: evitamos bucle vacío.
        split_byte = text.chars().next().map_or(0, char::len_utf8);
    }

    // Si hay un separador natural en la segunda mitad de la línea 1, cortamos ahí para mejor lectura.
    let prefix = &text[..split_byte];
    let min_nice_break = split_byte / 2;
    let nice_break = prefix
        .char_indices()
        .rev()
        .find(|&(idx, ch)| idx >= min_nice_break && matches!(ch, ' ' | '-' | '_' | '.'))
        .map(|(idx, ch)| {
            if ch == ' ' {
                idx
            } else {
                idx + ch.len_utf8()
            }
        });
    let line1_end = nice_break.filter(|&end| end > 0).unwrap_or(split_byte);
    let line1 = text[..line1_end].trim_end().to_owned();
    let rest = text[line1_end..].trim_start();

    if rest.is_empty() {
        return vec![line1];
    }
    if measure(rest) <= max_width {
        return vec![line1, rest.to_owned()];
    }

    let line2 = truncate_single_line(rest, max_width, &measure);
    vec![line1, line2]
}

fn get_column_width(widths: ColumnWidths, col: SortColumn) -> f32 {
    match col {
        SortColumn::Name => widths.name,
        SortColumn::Size => widths.size,
        SortColumn::Modified => widths.modified,
        SortColumn::Created => widths.created,
        SortColumn::Kind => widths.kind,
    }
}

fn set_column_width(widths: &mut ColumnWidths, col: SortColumn, value: f32) {
    match col {
        SortColumn::Name => widths.name = value.clamp(ColumnWidths::MIN_NAME, ColumnWidths::MAX_NAME),
        SortColumn::Size => widths.size = value.clamp(ColumnWidths::MIN_SIZE, ColumnWidths::MAX_SIZE),
        SortColumn::Modified => {
            widths.modified = value.clamp(ColumnWidths::MIN_DATE, ColumnWidths::MAX_DATE);
        }
        SortColumn::Created => {
            widths.created = value.clamp(ColumnWidths::MIN_DATE, ColumnWidths::MAX_DATE);
        }
        SortColumn::Kind => widths.kind = value.clamp(ColumnWidths::MIN_KIND, ColumnWidths::MAX_KIND),
    }
}

fn autofit_column_width(
    ui: &egui::Ui,
    col: SortColumn,
    visible: &[usize],
    entries: &[EntryInfo],
    hide_known_extensions: bool,
    lang: Lang,
) -> f32 {
    match col {
        SortColumn::Name => {
            let font = FontId::proportional(13.0);
            let mut max_w = 180.0_f32;
            for &idx in visible.iter().take(120) {
                if let Some(entry) = entries.get(idx) {
                    let name = display_file_name(&entry.name, entry.is_dir, hide_known_extensions);
                    let w = ui.fonts_mut(|fonts| {
                        fonts
                            .layout_no_wrap(name, font.clone(), Color32::WHITE)
                            .size()
                            .x
                    });
                    max_w = max_w.max(w + 48.0);
                }
            }
            max_w.clamp(ColumnWidths::MIN_NAME, ColumnWidths::MAX_NAME)
        }
        SortColumn::Size => ColumnWidths::default().size,
        SortColumn::Modified => ColumnWidths::default().modified,
        SortColumn::Created => ColumnWidths::default().created,
        SortColumn::Kind => {
            let font = FontId::proportional(12.5);
            let mut max_w = 100.0_f32;
            for &idx in visible.iter().take(120) {
                if let Some(entry) = entries.get(idx) {
                    let kind = entry_kind_label(entry, lang);
                    let w = ui.fonts_mut(|fonts| {
                        fonts
                            .layout_no_wrap(kind, font.clone(), Color32::WHITE)
                            .size()
                            .x
                    });
                    max_w = max_w.max(w + 24.0);
                }
            }
            max_w.clamp(ColumnWidths::MIN_KIND, ColumnWidths::MAX_KIND)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sort_header(
    ui: &mut egui::Ui,
    label: &str,
    sorted: Option<bool>,
    right_aligned: bool,
    columns: ColumnSettings,
    lang: Lang,
    pending_columns: &mut Option<ColumnSettings>,
    reset_widths: &mut bool,
) -> bool {
    let s = lang.strings();
    let response = if right_aligned {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if let Some(ascending) = sorted {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                paint_sort_indicator(
                    ui.painter(),
                    rect.shrink(1.5),
                    ascending,
                    ui.visuals().hyperlink_color,
                );
            }
            ui.add(egui::Button::new(RichText::new(label).strong()).frame(false))
        })
        .inner
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let response = ui.add(egui::Button::new(RichText::new(label).strong()).frame(false));
            if let Some(ascending) = sorted {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                paint_sort_indicator(
                    ui.painter(),
                    rect.shrink(1.5),
                    ascending,
                    ui.visuals().hyperlink_color,
                );
            }
            response
        })
        .inner
    };

    response.context_menu(|ui| {
        ui.label(RichText::new(s.col_visible_columns).strong());
        let mut next = columns;
        let mut changed = false;
        changed |= ui.checkbox(&mut next.size, s.col_size).changed();
        changed |= ui
            .checkbox(&mut next.modified, s.col_modified_long)
            .changed();
        changed |= ui
            .checkbox(&mut next.created, s.col_created_long)
            .changed();
        changed |= ui.checkbox(&mut next.kind, s.col_kind).changed();
        if changed {
            *pending_columns = Some(next);
        }
        ui.separator();
        if ui.button(s.col_reset_columns).clicked() {
            *pending_columns = Some(ColumnSettings::default());
            *reset_widths = true;
            ui.close();
        }
        if ui.button(s.col_reset_widths).clicked() {
            *reset_widths = true;
            ui.close();
        }
    });

    response.clicked()
}

fn trash_sort_header(
    ui: &mut egui::Ui,
    label: &str,
    sorted: Option<bool>,
    right_aligned: bool,
) -> bool {
    let response = if right_aligned {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if let Some(ascending) = sorted {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                paint_sort_indicator(
                    ui.painter(),
                    rect.shrink(1.5),
                    ascending,
                    ui.visuals().hyperlink_color,
                );
            }
            ui.add(egui::Button::new(RichText::new(label).strong()).frame(false))
        })
        .inner
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let response = ui.add(egui::Button::new(RichText::new(label).strong()).frame(false));
            if let Some(ascending) = sorted {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                paint_sort_indicator(
                    ui.painter(),
                    rect.shrink(1.5),
                    ascending,
                    ui.visuals().hyperlink_color,
                );
            }
            response
        })
        .inner
    };
    response.clicked()
}

fn archive_entry_context_menu(
    ui: &mut egui::Ui,
    entry: &ArchiveEntry,
    row_is_selected: bool,
    selected: &HashSet<PathBuf>,
    entries: &[ArchiveEntry],
    options: &TabUiOptions<'_>,
) -> Option<ArchiveAction> {
    let s = options.lang.strings();
    let mut action = None;
    let can_act = !options.archive_busy;

    let collect_inner_paths = || -> Vec<String> {
        if row_is_selected {
            entries
                .iter()
                .filter(|candidate| selected.contains(&candidate.virtual_path))
                .map(|candidate| candidate.inner_path.clone())
                .collect()
        } else {
            vec![entry.inner_path.clone()]
        }
    };

    if ui.button(s.open).clicked() {
        action = Some(if entry.is_dir {
            ArchiveAction::EnterDir(entry.inner_path.clone())
        } else {
            ArchiveAction::OpenFile(entry.inner_path.clone())
        });
    }
    ui.separator();
    if ui
        .add_enabled(can_act, egui::Button::new(s.ctx_copy))
        .clicked()
    {
        action = Some(ArchiveAction::CopyEntries(collect_inner_paths()));
    }
    if ui
        .add_enabled(can_act, egui::Button::new(s.archive_extract_selected))
        .clicked()
    {
        action = Some(ArchiveAction::ExtractSelected(collect_inner_paths()));
    }
    if ui
        .add_enabled(can_act, egui::Button::new(s.archive_extract_all))
        .clicked()
    {
        action = Some(ArchiveAction::ExtractAll);
    }

    action
}

fn trash_entry_context_menu(
    ui: &mut egui::Ui,
    entry: &TrashEntry,
    row_is_selected: bool,
    selected: &HashSet<PathBuf>,
    entries: &[TrashEntry],
    options: &TabUiOptions<'_>,
) -> Option<TrashAction> {
    let s = options.lang.strings();
    let mut action = None;
    let can_act = !options.trash_busy;

    let collect_items = || -> Vec<trash::TrashItem> {
        if row_is_selected {
            entries
                .iter()
                .filter(|candidate| selected.contains(&candidate.id_key))
                .map(|candidate| candidate.item.clone())
                .collect()
        } else {
            vec![entry.item.clone()]
        }
    };

    let collect_original_paths = || -> Vec<PathBuf> {
        if row_is_selected {
            entries
                .iter()
                .filter(|candidate| selected.contains(&candidate.id_key))
                .map(TrashEntry::original_parent_dir)
                .collect()
        } else {
            vec![entry.original_parent_dir()]
        }
    };

    if ui
        .add_enabled(can_act, egui::Button::new(s.trash_restore))
        .clicked()
    {
        action = Some(TrashAction::Restore(collect_items()));
    }
    if ui.button(s.trash_copy_original_location).clicked() {
        action = Some(TrashAction::CopyOriginalLocations(collect_original_paths()));
    }
    ui.separator();
    let error_color = ui.visuals().error_fg_color;
    let delete_label = if can_act {
        RichText::new(s.trash_delete_permanent).color(error_color)
    } else {
        RichText::new(s.trash_delete_permanent)
    };
    if ui
        .add_enabled(can_act, egui::Button::new(delete_label))
        .clicked()
    {
        action = Some(TrashAction::ConfirmPurge(collect_items()));
    }

    action
}

fn format_trash_size(size: TrashSize, lang: Lang) -> String {
    match size {
        TrashSize::Bytes(bytes) => format_size(bytes),
        TrashSize::Entries(entries) => lang.count_elements(entries),
        TrashSize::Unknown => "—".to_owned(),
    }
}

fn format_trash_deleted(seconds: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%d/%m/%Y %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

fn entry_kind_label(entry: &EntryInfo, lang: Lang) -> String {
    lang.path_kind_label(&entry.path, entry.is_dir)
}

fn is_archive_entry(entry: &EntryInfo) -> bool {
    !entry.is_dir && integrations::is_archive(&entry.path)
}

pub(crate) fn marquee_selection_with_mode(
    mode: MarqueeMode,
    base: &HashSet<PathBuf>,
    items_content: &[(PathBuf, egui::Rect)],
    selection_rect_content: egui::Rect,
) -> HashSet<PathBuf> {
    let mut selection = match mode {
        MarqueeMode::Replace => HashSet::new(),
        MarqueeMode::Toggle | MarqueeMode::Add => base.clone(),
    };
    for (path, rect) in items_content {
        if !rect.intersects(selection_rect_content) {
            continue;
        }
        match mode {
            MarqueeMode::Replace | MarqueeMode::Add => {
                selection.insert(path.clone());
            }
            MarqueeMode::Toggle => {
                if !selection.remove(path) {
                    selection.insert(path.clone());
                }
            }
        }
    }
    selection
}

#[cfg(test)]
pub(crate) fn marquee_selection(
    base: &Option<HashSet<PathBuf>>,
    items: &[(PathBuf, egui::Rect)],
    selection_rect: egui::Rect,
) -> HashSet<PathBuf> {
    match base {
        Some(base) => {
            marquee_selection_with_mode(MarqueeMode::Add, base, items, selection_rect)
        }
        None => marquee_selection_with_mode(
            MarqueeMode::Replace,
            &HashSet::new(),
            items,
            selection_rect,
        ),
    }
}

#[cfg(test)]
pub(crate) fn entry_integrations_visible(
    entry: &EntryInfo,
    integrations: &AvailableIntegrations,
) -> bool {
    !entry_menu_spec(&[entry], integrations).tools.is_empty()
}

#[cfg(test)]
pub(crate) fn empty_integrations_visible(integrations: &AvailableIntegrations) -> bool {
    integrations.vscode.is_some() || integrations.terminal
}

fn entry_context_menu(
    ui: &mut egui::Ui,
    entry: &EntryInfo,
    row_is_selected: bool,
    entries: &[EntryInfo],
    selected: &HashSet<PathBuf>,
    current_dir: &Path,
    options: &TabUiOptions<'_>,
) -> Option<ContextAction> {
    setup_context_menu_ui(ui);
    let mut action = None;
    let s = options.lang.strings();
    let selection: Vec<_> = if row_is_selected && selected.len() > 1 {
        entries.iter().filter(|item| selected.contains(&item.path)).collect()
    } else {
        vec![entry]
    };
    let spec = entry_menu_spec(&selection, options.integrations);
    let context_paths = || selection.iter().map(|item| item.path.clone()).collect();
    let paste_target = if selection.len() == 1 && entry.is_dir {
        entry.path.clone()
    } else {
        current_dir.to_path_buf()
    };

    // Barra superior compacta de acciones rápidas.
    if let Some(quick) = context_quick_bar(ui, options.lang, true, options.has_clipboard, true, true)
    {
        action = Some(match quick {
            QuickBarAction::Cut => ContextAction::Cut(context_paths()),
            QuickBarAction::Copy => ContextAction::Copy(context_paths()),
            QuickBarAction::Paste => ContextAction::Paste {
                target_dir: paste_target,
            },
            QuickBarAction::Rename => ContextAction::Rename {
                path: entry.path.clone(),
            },
            QuickBarAction::Delete { permanent } => ContextAction::Delete {
                paths: context_paths(),
                permanent,
            },
        });
    }

    context_separator(ui);

    // Grupo 1: Apertura y acceso rápido.
    for item in &spec.primary {
        match item {
            EntryMenuItem::Open
                if context_menu_row(ui, ContextMenuIcon::Open, s.open, Some("Enter"), true)
                    .clicked() =>
            {
                action = Some(ContextAction::Open {
                    path: entry.path.clone(),
                    is_dir: entry.is_dir,
                });
            }
            EntryMenuItem::OpenNewTab
                if context_menu_row(
                    ui,
                    ContextMenuIcon::OpenNewTab,
                    s.open_new_tab,
                    None,
                    false,
                )
                .clicked() =>
            {
                action = Some(ContextAction::OpenNewTab {
                    path: entry.path.clone(),
                });
            }
            EntryMenuItem::OpenNewWindow
                if context_menu_row(
                    ui,
                    ContextMenuIcon::OpenNewTab,
                    s.open_new_window,
                    None,
                    false,
                )
                .clicked() =>
            {
                action = Some(ContextAction::OpenNewWindow {
                    path: entry.path.clone(),
                });
            }
            EntryMenuItem::OpenInExplorer
                if context_menu_row(
                    ui,
                    ContextMenuIcon::OpenNewTab,
                    s.ctx_open_in_explorer,
                    None,
                    false,
                )
                .clicked() =>
            {
                action = Some(ContextAction::OpenInExplorer(entry.path.clone()));
            }
            EntryMenuItem::TogglePin => {
                let is_pinned = options.pinned.contains(&pinned_key(&entry.path));
                let (icon, label) = if is_pinned {
                    (ContextMenuIcon::Unpin, s.ctx_unpin)
                } else {
                    (ContextMenuIcon::Pin, s.ctx_pin)
                };
                if context_menu_row(ui, icon, label, None, false).clicked() {
                    action = Some(ContextAction::TogglePin(entry.path.clone()));
                }
            }
            EntryMenuItem::CopyPath
                if context_menu_row(
                    ui,
                    ContextMenuIcon::CopyPath,
                    s.ctx_copy_path,
                    Some("Ctrl+Shift+C"),
                    false,
                )
                .clicked() =>
            {
                action = Some(ContextAction::CopyPath(context_paths()));
            }
            _ => {}
        }
    }

    // Grupo 2: Herramientas externas detectadas.
    if !spec.tools.is_empty() {
        context_separator(ui);
        for item in &spec.tools {
            match item {
                EntryMenuItem::SevenZip => {
                    context_menu_submenu(ui, ContextMenuIcon::Archive, "7-Zip", |ui| {
                        let archives: Vec<_> = selection.iter().copied()
                            .filter(|item| is_archive_entry(item)).collect();
                        if selection.len() == 1 && !archives.is_empty()
                            && let Some(exe) = &options.integrations.seven_zip_fm
                            && ui.button(s.ctx_7z_open).clicked()
                        {
                            action = Some(ContextAction::Integration(IntegrationAction::SevenZipOpen {
                                exe: exe.clone(), archive: entry.path.clone(),
                            }));
                            ui.close();
                        }
                        if let Some(exe) = &options.integrations.seven_zip_g {
                            if !archives.is_empty() {
                                let folder = integrations::archive_stem(&archives[0].path);
                                let extract_here = ui.button(s.ctx_7z_extract_here).clicked();
                                let extract_to = ui.button(if archives.len() == 1 {
                                    options.lang.seven_zip_extract_to(&folder)
                                } else {
                                    s.ctx_7z_extract_folders.to_owned()
                                }).clicked();
                                if extract_here || extract_to {
                                    let jobs = archives.iter().map(|item| {
                                        let parent = item.path.parent().unwrap_or(current_dir);
                                        let destination = if extract_here { parent.to_path_buf() } else {
                                            parent.join(integrations::archive_stem(&item.path))
                                        };
                                        (item.path.clone(), destination)
                                    }).collect();
                                    action = Some(ContextAction::Integration(IntegrationAction::SevenZipExtract {
                                        exe: exe.clone(), jobs,
                                    }));
                                    ui.close();
                                }
                            }
                            if selection.len() == 1 {
                                let archive_name = if integrations::is_archive(&entry.path) {
                                    format!("{}.7z", entry.name)
                                } else {
                                    integrations::archive_name(&entry.path)
                                };
                                if ui.button(options.lang.seven_zip_add_to(&archive_name)).clicked() {
                                    action = Some(ContextAction::Integration(IntegrationAction::SevenZipAdd {
                                        exe: exe.clone(),
                                        archive: entry.path.parent().unwrap_or(current_dir).join(&archive_name),
                                        source: entry.path.clone(),
                                    }));
                                    ui.close();
                                }
                            }
                            if ui.button(s.ctx_7z_add_wizard).clicked() {
                                action = Some(ContextAction::Integration(IntegrationAction::SevenZipAddWizard {
                                    exe: exe.clone(), sources: context_paths(),
                                }));
                                ui.close();
                            }
                        }
                    });
                }
                EntryMenuItem::Terminal => {
                    context_menu_submenu(
                        ui,
                        ContextMenuIcon::Terminal,
                        s.ctx_open_in_terminal,
                        |ui| {
                            for (label, shell) in [
                                ("CMD", TerminalShell::Cmd),
                                ("PowerShell", TerminalShell::PowerShell),
                                (s.ctx_cmd_admin, TerminalShell::CmdAdmin),
                                (s.ctx_powershell_admin, TerminalShell::PowerShellAdmin),
                            ] {
                                if ui.button(label).clicked() {
                                    action = Some(ContextAction::Integration(
                                        IntegrationAction::Terminal {
                                            shell,
                                            dir: entry.path.clone(),
                                            wt_exe: options
                                                .integrations
                                                .effective_windows_terminal()
                                                .map(Path::to_path_buf),
                                        },
                                    ));
                                    ui.close();
                                }
                            }
                        },
                    );
                }
                EntryMenuItem::NotepadPlusPlus => {
                    if let Some(exe) = options.integrations.effective_notepad() {
                        let label = if options.integrations.notepad_plus_plus.is_some() {
                            s.ctx_edit_notepad
                        } else {
                            s.ctx_edit_notepad_win
                        };
                        if context_menu_row(
                            ui,
                            ContextMenuIcon::Notepad,
                            label,
                            None,
                            false,
                        )
                        .clicked()
                        {
                            action = Some(ContextAction::Integration(
                                IntegrationAction::NotepadPlusPlus {
                                    exe: exe.to_path_buf(),
                                    file: entry.path.clone(),
                                },
                            ));
                        }
                    }
                }
                EntryMenuItem::VsCode => {
                    if let Some(exe) = &options.integrations.vscode
                        && context_menu_row(
                            ui,
                            ContextMenuIcon::VsCode,
                            s.ctx_open_with_vscode,
                            None,
                            false,
                        )
                        .clicked()
                    {
                        action = Some(ContextAction::Integration(IntegrationAction::VsCode {
                            exe: exe.clone(),
                            target: entry.path.clone(),
                        }));
                    }
                }
                EntryMenuItem::Vlc => {
                    if let Some(exe) = &options.integrations.vlc {
                        context_menu_submenu(ui, ContextMenuIcon::Media, "VLC", |ui| {
                            if ui.button(s.ctx_vlc_play).clicked() {
                                action = Some(ContextAction::Integration(
                                    IntegrationAction::VlcPlay {
                                        exe: exe.clone(),
                                        target: entry.path.clone(),
                                    },
                                ));
                                ui.close();
                            }
                            if ui.button(s.ctx_vlc_enqueue).clicked() {
                                action = Some(ContextAction::Integration(
                                    IntegrationAction::VlcEnqueue {
                                        exe: exe.clone(),
                                        target: entry.path.clone(),
                                    },
                                ));
                                ui.close();
                            }
                        });
                    }
                }
                EntryMenuItem::Defender => {
                    if let Some(exe) = &options.integrations.windows_defender
                        && context_menu_row(
                            ui,
                            ContextMenuIcon::Shield,
                            s.ctx_defender_scan,
                            None,
                            false,
                        )
                        .clicked()
                    {
                        action = Some(ContextAction::Integration(
                            IntegrationAction::DefenderScan {
                                exe: exe.clone(),
                                paths: context_paths(),
                            },
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    let extra_gdrive =
        selection.len() == 1 && options.integrations.is_in_google_drive(&entry.path);
    let custom_ctx = integrations::CustomTargetContext {
        path: &entry.path,
        is_dir: entry.is_dir,
        is_background: false,
        is_multiple: selection.len() > 1,
    };
    let extra_custom: Vec<&crate::config::CustomIntegration> = options
        .integrations
        .custom
        .iter()
        .filter(|c| c.show_in_context_menu && integrations::custom_integration_matches(c, &custom_ctx))
        .collect();
    if extra_gdrive || !extra_custom.is_empty() {
        if spec.tools.is_empty() {
            context_separator(ui);
        }
        if extra_gdrive {
            context_menu_submenu(ui, ContextMenuIcon::Open, "Google Drive", |ui| {
                if ui.button(s.ctx_gdrive_open).clicked() {
                    action = Some(ContextAction::Integration(IntegrationAction::GoogleDrive {
                        path: entry.path.clone(),
                        action: integrations::GoogleDriveAction::OpenInDrive,
                    }));
                    ui.close();
                }
                if ui.button(s.ctx_gdrive_copy_link).clicked() {
                    action = Some(ContextAction::Integration(IntegrationAction::GoogleDrive {
                        path: entry.path.clone(),
                        action: integrations::GoogleDriveAction::CopyLink,
                    }));
                    ui.close();
                }
            });
        }
        let wt_exe = options
            .integrations
            .effective_windows_terminal()
            .map(Path::to_path_buf);
        let (standalone_custom, grouped_custom) =
            integrations::group_custom_integrations(&extra_custom);
        for custom in standalone_custom {
            if context_menu_row(ui, ContextMenuIcon::Open, &custom.name, None, false).clicked() {
                action = Some(ContextAction::Integration(
                    integrations::build_custom_action(
                        custom,
                        &entry.path,
                        entry.is_dir,
                        wt_exe.clone(),
                    ),
                ));
            }
        }
        for (group_name, items) in grouped_custom {
            context_menu_submenu(ui, ContextMenuIcon::Open, &group_name, |ui| {
                for custom in items {
                    if ui.button(&custom.name).clicked() {
                        action = Some(ContextAction::Integration(
                            integrations::build_custom_action(
                                custom,
                                &entry.path,
                                entry.is_dir,
                                wt_exe.clone(),
                            ),
                        ));
                        ui.close();
                    }
                }
            });
        }
    }

    // Grupo 3: Cierre anclado (siempre el último elemento).
    context_separator(ui);
    if context_menu_row(
        ui,
        ContextMenuIcon::Properties,
        s.properties,
        Some("Alt+Enter"),
        false,
    )
    .clicked()
    {
        action = Some(ContextAction::Properties(context_paths()));
    }

    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct TestDroppedFile(PathBuf);

    impl egui::DroppedFile for TestDroppedFile {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn external_drop_respects_pointer_and_target_rect() {
        let path = PathBuf::from(r"C:\temp\archivo.txt");
        let raw = egui::RawInput {
            events: vec![egui::Event::PointerMoved(egui::pos2(20.0, 20.0))],
            dropped_files: vec![std::sync::Arc::new(TestDroppedFile(path.clone()))],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(raw, |ui| {
            let ctx = ui.ctx();
            let inside = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 100.0));
            let outside =
                egui::Rect::from_min_max(egui::pos2(200.0, 200.0), egui::pos2(300.0, 300.0));
            assert_eq!(external_drop_on_rect(ctx, inside), Some(vec![path.clone()]));
            assert_eq!(external_drop_on_rect(ctx, outside), None);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn external_hover_is_detected_from_raw_input() {
        let raw = egui::RawInput {
            events: vec![egui::Event::PointerMoved(egui::pos2(20.0, 20.0))],
            hovered_files: vec![egui::HoveredFile {
                path: Some(PathBuf::from(r"C:\temp\archivo.txt")),
                mime: "text/plain".to_owned(),
            }],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(raw, |ui| {
            let ctx = ui.ctx();
            let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 100.0));
            assert!(external_files_active(ctx));
            assert!(external_pointer_over(ctx, rect));
        });
        output.textures_delta.clear();
    }

    fn fake_entry(path: &str, is_dir: bool) -> EntryInfo {
        let path = PathBuf::from(path);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        EntryInfo {
            name_lower: name.to_lowercase(),
            name,
            path,
            is_dir,
            size: 0,
            created: None,
            modified: None,
            is_mpeg_ts: false,
            relative_location: None,
        }
    }

    #[test]
    fn entry_menu_orders_groups_and_anchors_properties_last() {
        let all_tools = AvailableIntegrations {
            seven_zip_fm: Some(PathBuf::from(r"C:\7z\7zFM.exe")),
            seven_zip_g: Some(PathBuf::from(r"C:\7z\7zG.exe")),
            notepad_plus_plus: Some(PathBuf::from(r"C:\npp\notepad++.exe")),
            vlc: Some(PathBuf::from(r"C:\vlc\vlc.exe")),
            vscode: Some(PathBuf::from(r"C:\code\Code.exe")),
            windows_defender: Some(PathBuf::from(r"C:\defender\MpCmdRun.exe")),
            terminal: true,
            ..AvailableIntegrations::default()
        };

        let file = fake_entry(r"C:\demo\foto.png", false);
        let file_spec = entry_menu_spec(&[&file], &all_tools);
        assert_eq!(
            file_spec.primary,
            vec![EntryMenuItem::Open, EntryMenuItem::CopyPath]
        );
        assert_eq!(
            file_spec.tools,
            vec![
                EntryMenuItem::SevenZip,
                EntryMenuItem::Defender,
            ]
        );
        assert_eq!(file_spec.footer, vec![EntryMenuItem::Properties]);

        let folder = fake_entry(r"C:\demo\proyecto", true);
        let folder_spec = entry_menu_spec(&[&folder], &all_tools);
        assert_eq!(
            folder_spec.primary,
            vec![
                EntryMenuItem::Open,
                EntryMenuItem::OpenNewTab,
                EntryMenuItem::OpenNewWindow,
                EntryMenuItem::OpenInExplorer,
                EntryMenuItem::TogglePin,
                EntryMenuItem::CopyPath,
            ]
        );
        assert_eq!(
            folder_spec.tools,
            vec![
                EntryMenuItem::SevenZip,
                EntryMenuItem::Terminal,
                EntryMenuItem::VsCode,
                EntryMenuItem::Defender,
            ]
        );
        assert_eq!(folder_spec.footer, vec![EntryMenuItem::Properties]);

        let empty_tools = AvailableIntegrations::default();
        let minimal_spec = entry_menu_spec(&[&file], &empty_tools);
        assert!(minimal_spec.tools.is_empty());
        assert_eq!(minimal_spec.footer, vec![EntryMenuItem::Properties]);
    }

    #[test]
    fn folder_menu_adapts_for_empty_space_and_keeps_properties_last() {
        let integrations = AvailableIntegrations {
            terminal: true,
            vscode: Some(PathBuf::from(r"C:\code\Code.exe")),
            ..AvailableIntegrations::default()
        };
        let options = FolderMenuOptions {
            has_clipboard: true,
            pinned: false,
            integrations: &integrations,
            lang: Lang::Es,
            show_open: false,
            show_pin: false,
            show_refresh: true,
        };
        let spec = folder_menu_spec(&options);
        assert_eq!(
            spec.primary,
            vec![
                FolderMenuItem::OpenInExplorer,
                FolderMenuItem::NewFolder,
                FolderMenuItem::NewNotepadFile,
                FolderMenuItem::Refresh,
                FolderMenuItem::CopyPath,
            ]
        );
        assert_eq!(
            spec.tools,
            vec![FolderMenuItem::Terminal, FolderMenuItem::VsCode]
        );
        assert_eq!(spec.footer, vec![FolderMenuItem::Properties]);
    }

    #[test]
    fn context_menu_frames_show_only_applicable_integrations() {
        let integrations = AvailableIntegrations {
            seven_zip_g: Some("7zG.exe".into()),
            notepad_plus_plus: Some("notepad++.exe".into()),
            vlc: Some("vlc.exe".into()),
            vscode: Some("Code.exe".into()),
            windows_defender: Some("MpCmdRun.exe".into()),
            terminal: true,
            ..Default::default()
        };
        let folder = fake_entry(r"C:\demo\proyecto.MP4", true);
        let video = fake_entry(r"C:\demoideo.mp4", false);
        let code = fake_entry(r"C:\demo\main.RS", false);
        // Assert against the menu that is drawn, including ordering and separators.
        for (entry, multi, expected) in [
            (&folder, false, [true, false, false, true]),
            (&video, false, [false, false, true, false]),
            (&code, false, [true, true, false, false]),
            (&folder, true, [false, false, false, false]),
        ] {
            let entries = [folder.clone(), video.clone(), code.clone()];
            let selected = if multi { HashSet::from([folder.path.clone(), code.path.clone()]) }
                else { HashSet::from([entry.path.clone()]) };
            let lang = Lang::En;
            let columns = crate::config::ColumnSettings::default();
            let pinned = HashSet::new();
            let options = TabUiOptions {
                lang, integrations: &integrations, columns: &columns,
                column_widths: ColumnWidths::default(), pinned: &pinned,
                has_clipboard: true, hide_known_extensions: false,
                view_mode: crate::config::ViewMode::Details, trash_busy: false, archive_busy: false,
            };
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                entry_context_menu(ui, entry, true, &entries, &selected, Path::new(r"C:\demo"), &options);
            });
            output.textures_delta.clear();
            let mut labels = Vec::new();
            for clipped in &output.shapes {
                if let egui::epaint::Shape::Text(text) = &clipped.shape {
                    labels.push(text.galley.text());
                }
            }
            let s = lang.strings();
            for (label, visible) in [s.ctx_open_with_vscode, s.ctx_edit_notepad, "VLC", s.ctx_open_in_terminal]
                .into_iter().zip(expected)
            {
                assert_eq!(labels.contains(&label), visible, "{label}: {labels:?}");
            }
            assert_eq!(labels.contains(&s.open), !multi);
            assert!(labels.contains(&"7-Zip") && labels.contains(&s.ctx_defender_scan));
            assert!(labels.ends_with(&[s.properties, "Alt+Enter"]));
        }
    }

    #[test]
    fn context_menu_groups_google_drive_and_custom_submenus() {
        let integrations = AvailableIntegrations {
            google_drive_roots: vec![PathBuf::from(r"G:\")],
            custom: vec![
                crate::config::CustomIntegration {
                    name: "Claude Code".to_owned(),
                    enabled: true,
                    group: Some("Abrir con IA".to_owned()),
                    kind: crate::config::CustomIntegrationKind::Terminal,
                    command: "claude".to_owned(),
                    args: Vec::new(),
                    target: crate::config::CustomTarget::FolderOrBackground,
                    allow_multiple: false,
                    extensions: Vec::new(),
                    show_in_context_menu: true,
                    show_in_palette: true,
                },
                crate::config::CustomIntegration {
                    name: "Quick Diff".to_owned(),
                    enabled: true,
                    group: None,
                    kind: crate::config::CustomIntegrationKind::Executable,
                    command: "diff.exe".to_owned(),
                    args: vec!["{path}".to_owned()],
                    target: crate::config::CustomTarget::Both,
                    allow_multiple: false,
                    extensions: Vec::new(),
                    show_in_context_menu: true,
                    show_in_palette: true,
                },
            ],
            ..Default::default()
        };

        let gdrive_folder = fake_entry(r"G:\Mi unidad\Proyecto", true);
        let local_folder = fake_entry(r"C:\demo\Proyecto", true);
        let columns = crate::config::ColumnSettings::default();
        let pinned = HashSet::new();
        let options = TabUiOptions {
            lang: Lang::Es,
            integrations: &integrations,
            columns: &columns,
            column_widths: ColumnWidths::default(),
            pinned: &pinned,
            has_clipboard: false,
            hide_known_extensions: false,
            view_mode: crate::config::ViewMode::Details,
            trash_busy: false,
            archive_busy: false,
        };

        let render_labels = |entry: &EntryInfo| -> Vec<String> {
            let entries = [entry.clone()];
            let selected = HashSet::from([entry.path.clone()]);
            let parent = entry.path.parent().unwrap_or(Path::new(r"C:\"));
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                entry_context_menu(ui, entry, true, &entries, &selected, parent, &options);
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        let gdrive_labels = render_labels(&gdrive_folder);
        assert!(gdrive_labels.iter().any(|l| l == "Google Drive"));
        assert!(gdrive_labels.iter().any(|l| l == "Abrir con IA"));
        assert!(gdrive_labels.iter().any(|l| l == "Quick Diff"));
        // Los 2 subelementos de Google Drive están agrupados en el submenú, no sueltos en raíz.
        let s = Lang::Es.strings();
        assert!(!gdrive_labels.iter().any(|l| l == s.ctx_gdrive_open));
        assert!(!gdrive_labels.iter().any(|l| l == s.ctx_gdrive_copy_link));

        let local_labels = render_labels(&local_folder);
        assert!(!local_labels.iter().any(|l| l == "Google Drive"));
        assert!(local_labels.iter().any(|l| l == "Abrir con IA"));
    }

    #[test]
    fn wrap_two_lines_fits_short_wraps_medium_and_ellipsizes_long_names() {
        let mono_measure = |text: &str| text.chars().count() as f32 * 8.0;

        // Cabe en una sola línea (10 chars * 8 = 80 <= 100).
        let short = wrap_two_lines_with_ellipsis("notas.txt", 100.0, mono_measure);
        assert_eq!(short, vec!["notas.txt"]);

        // Cabe en 2 líneas sin elipsis.
        let medium = wrap_two_lines_with_ellipsis("proyecto anual 2026", 96.0, mono_measure);
        assert_eq!(medium.len(), 2);
        assert!(!medium[1].ends_with('…'));
        assert!(mono_measure(&medium[0]) <= 96.0);
        assert!(mono_measure(&medium[1]) <= 96.0);

        // Excede 2 líneas: se trunca limpiamente con `…` dentro de max_width.
        let long = wrap_two_lines_with_ellipsis(
            "documento_financiero_trimestral_con_nombre_muy_largo_final.pdf",
            96.0,
            mono_measure,
        );
        assert_eq!(long.len(), 2);
        assert!(long[1].ends_with('…'), "esperaba elipsis en {:?}", long);
        assert!(mono_measure(&long[0]) <= 96.0);
        assert!(mono_measure(&long[1]) <= 96.0);
    }

    #[test]
    fn icon_view_metrics_scale_across_small_large_and_giant() {
        let small = icon_view_metrics(ViewMode::SmallIcons);
        let large = icon_view_metrics(ViewMode::LargeIcons);
        let giant = icon_view_metrics(ViewMode::GiantIcons);

        assert!(small.thumb_box >= 64.0 && small.thumb_box <= 76.0);
        assert!(large.thumb_box >= 128.0 && large.thumb_box <= 144.0);
        assert!(giant.thumb_box >= 192.0 && giant.thumb_box <= 224.0);
        assert!(small.cell_width < large.cell_width && large.cell_width < giant.cell_width);
        assert!(
            small.thumb_request_size < large.thumb_request_size
                && large.thumb_request_size < giant.thumb_request_size
        );
    }

    #[test]
    fn ensure_visible_offset_keeps_visible_item_and_minimal_scrolls() {
        // Elemento completamente visible: conserva el offset actual.
        assert_eq!(
            ensure_visible_offset(120.0, 200.0, 1000.0, 150.0, 250.0),
            120.0
        );
        // Elemento por encima del viewport: alinea su borde superior.
        assert_eq!(
            ensure_visible_offset(300.0, 200.0, 1000.0, 80.0, 120.0),
            80.0
        );
        // Elemento por debajo del viewport: muestra su borde inferior.
        assert_eq!(
            ensure_visible_offset(100.0, 200.0, 1000.0, 450.0, 500.0),
            300.0
        );
    }

    #[test]
    fn ensure_visible_offset_clamps_last_item_without_overscroll() {
        let max_offset = 800.0;
        // Último elemento ya visible al final: mantiene el offset máximo.
        assert_eq!(
            ensure_visible_offset(max_offset, 200.0, 1000.0, 973.0, 1000.0),
            max_offset
        );
        // Último elemento con un offset previo pasado de rango.
        assert_eq!(
            ensure_visible_offset(2500.0, 200.0, 1000.0, 973.0, 1000.0),
            max_offset
        );
        // Segundo pase tras el clamp: no rebota ni deja zona vacía.
        assert_eq!(
            ensure_visible_offset(max_offset, 200.0, 1000.0, 973.0, 1000.0),
            max_offset
        );
    }

    #[test]
    fn ensure_visible_offset_returns_zero_for_short_content_or_invalid_viewport() {
        assert_eq!(
            ensure_visible_offset(75.0, 300.0, 250.0, 100.0, 140.0),
            0.0
        );
        assert_eq!(
            ensure_visible_offset(75.0, 300.0, 300.0, 100.0, 140.0),
            0.0
        );
        assert_eq!(
            ensure_visible_offset(75.0, 0.0, 1000.0, 100.0, 140.0),
            0.0
        );
    }

    #[test]
    fn ensure_visible_offset_list_columns_moves_only_minimally() {
        let viewport = 500.0;
        let total = 1000.0;
        // Columnas visibles dentro del viewport mantienen el offset actual.
        assert_eq!(
            ensure_visible_offset(0.0, viewport, total, 0.0, 224.0),
            0.0
        );
        assert_eq!(
            ensure_visible_offset(0.0, viewport, total, 230.0, 454.0),
            0.0
        );
        // Columna a la derecha: desplazamiento mínimo hasta su borde derecho.
        let right = ensure_visible_offset(0.0, viewport, total, 690.0, 914.0);
        assert_eq!(right, 414.0);
        // Volver a una columna a la izquierda: desplazamiento mínimo hasta su borde izquierdo.
        assert_eq!(
            ensure_visible_offset(right, viewport, total, 230.0, 454.0),
            230.0
        );
        assert_eq!(
            ensure_visible_offset(230.0, viewport, total, 0.0, 224.0),
            0.0
        );
    }

    #[test]
    fn resolve_wheel_scroll_delta_list_scrolls_horizontally_and_respects_native_x_and_ctrl() {
        let down = resolve_wheel_scroll_delta(ViewMode::List, Vec2::new(0.0, -12.0), false, false);
        assert_eq!(down, ResolvedWheelScroll { dx: 12.0, dy: 0.0 });

        let up = resolve_wheel_scroll_delta(ViewMode::List, Vec2::new(0.0, 9.0), false, false);
        assert_eq!(up, ResolvedWheelScroll { dx: -9.0, dy: 0.0 });

        let native_x_and_y =
            resolve_wheel_scroll_delta(ViewMode::List, Vec2::new(7.0, -12.0), false, false);
        assert_eq!(
            native_x_and_y,
            ResolvedWheelScroll { dx: -7.0, dy: 0.0 }
        );

        let native_x =
            resolve_wheel_scroll_delta(ViewMode::List, Vec2::new(-4.0, 0.0), false, false);
        assert_eq!(native_x, ResolvedWheelScroll { dx: 4.0, dy: 0.0 });

        let ctrl =
            resolve_wheel_scroll_delta(ViewMode::List, Vec2::new(7.0, -12.0), true, false);
        assert_eq!(ctrl, ResolvedWheelScroll { dx: 0.0, dy: 0.0 });

        assert_eq!(clamp_scroll_offset(10.0, 50.0, 400.0, 150.0), 60.0);
        assert_eq!(clamp_scroll_offset(230.0, 50.0, 400.0, 150.0), 250.0);
        assert_eq!(clamp_scroll_offset(5.0, -20.0, 400.0, 150.0), 0.0);
        assert_eq!(clamp_scroll_offset(5.0, 20.0, 100.0, 150.0), 0.0);
    }

    #[test]
    fn resolve_wheel_scroll_delta_details_separates_vertical_shift_horizontal_and_ctrl() {
        let vertical =
            resolve_wheel_scroll_delta(ViewMode::Details, Vec2::new(0.0, -15.0), false, false);
        assert_eq!(vertical, ResolvedWheelScroll { dx: 0.0, dy: 15.0 });

        let shift =
            resolve_wheel_scroll_delta(ViewMode::Details, Vec2::new(0.0, -15.0), false, true);
        assert_eq!(shift, ResolvedWheelScroll { dx: 15.0, dy: 0.0 });

        let shift_with_x =
            resolve_wheel_scroll_delta(ViewMode::Details, Vec2::new(-4.0, -15.0), false, true);
        assert_eq!(shift_with_x, ResolvedWheelScroll { dx: 4.0, dy: 0.0 });

        let native =
            resolve_wheel_scroll_delta(ViewMode::Details, Vec2::new(6.0, -5.0), false, false);
        assert_eq!(native, ResolvedWheelScroll { dx: -6.0, dy: 5.0 });

        let ctrl =
            resolve_wheel_scroll_delta(ViewMode::Details, Vec2::new(0.0, -15.0), true, false);
        assert_eq!(ctrl, ResolvedWheelScroll { dx: 0.0, dy: 0.0 });
    }

    #[test]
    fn resolve_wheel_scroll_delta_icons_scroll_vertically_only() {
        for mode in [
            ViewMode::SmallIcons,
            ViewMode::LargeIcons,
            ViewMode::GiantIcons,
        ] {
            let normal = resolve_wheel_scroll_delta(mode, Vec2::new(8.0, -15.0), false, false);
            assert_eq!(normal, ResolvedWheelScroll { dx: 0.0, dy: 15.0 });

            let ctrl = resolve_wheel_scroll_delta(mode, Vec2::new(8.0, -15.0), true, false);
            assert_eq!(ctrl, ResolvedWheelScroll { dx: 0.0, dy: 0.0 });
        }
        let large = resolve_wheel_scroll_delta(
            ViewMode::LargeIcons,
            Vec2::new(0.0, 7.0),
            false,
            false,
        );
        assert_eq!(large, ResolvedWheelScroll { dx: 0.0, dy: -7.0 });
    }

    #[test]
    fn entry_menu_includes_open_in_explorer_only_for_single_folder() {
        let integrations = AvailableIntegrations::default();
        let folder_a = fake_entry(r"C:\demo\carpeta_a", true);
        let folder_b = fake_entry(r"C:\demo\carpeta_b", true);
        let file = fake_entry(r"C:\demo\archivo.txt", false);

        let folder_spec = entry_menu_spec(&[&folder_a], &integrations);
        assert!(folder_spec.primary.contains(&EntryMenuItem::OpenInExplorer));

        let file_spec = entry_menu_spec(&[&file], &integrations);
        assert!(!file_spec.primary.contains(&EntryMenuItem::OpenInExplorer));

        let multi_spec = entry_menu_spec(&[&folder_a, &folder_b], &integrations);
        assert!(!multi_spec.primary.contains(&EntryMenuItem::OpenInExplorer));
    }

    #[test]
    fn folder_menu_includes_open_in_explorer_for_folder_background() {
        let integrations = AvailableIntegrations::default();
        let options = FolderMenuOptions {
            has_clipboard: false,
            pinned: false,
            integrations: &integrations,
            lang: Lang::Es,
            show_open: false,
            show_pin: true,
            show_refresh: true,
        };
        let spec = folder_menu_spec(&options);
        assert!(spec.primary.contains(&FolderMenuItem::OpenInExplorer));
    }

    #[test]
    fn marquee_content_coordinates_follow_scrolled_viewport() {
        let viewport_rect =
            egui::Rect::from_min_size(egui::pos2(100.0, 80.0), Vec2::new(400.0, 300.0));
        let scroll = Vec2::new(0.0, 600.0);
        let screen_start = egui::pos2(110.0, 156.0);
        let screen_end = egui::pos2(160.0, 181.0);
        let content_start = screen_to_content(screen_start, viewport_rect.min, scroll);
        let content_end = screen_to_content(screen_end, viewport_rect.min, scroll);
        assert_eq!(content_start, egui::pos2(10.0, 676.0));
        assert_eq!(content_end, egui::pos2(60.0, 701.0));
        assert_eq!(
            content_to_screen(content_start, viewport_rect.min, scroll),
            screen_start
        );
        assert_eq!(
            content_to_screen(content_end, viewport_rect.min, scroll),
            screen_end
        );

        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.set_entries(
            (0..40)
                .map(|index| fake_entry(&format!(r"C:\root\item_{index:02}.txt"), false))
                .collect(),
        );
        let selection_rect = egui::Rect::from_two_pos(content_start, content_end);
        let items_content =
            tab.row_marquee_items_content(27.0, 400.0, selection_rect);
        assert_eq!(items_content.len(), 1);
        assert_eq!(items_content[0].0, PathBuf::from(r"C:\root\item_25.txt"));
        assert_eq!(
            items_content[0].1,
            egui::Rect::from_min_size(egui::pos2(0.0, 25.0 * 27.0), Vec2::new(400.0, 27.0))
        );

        let selection = marquee_selection_with_mode(
            MarqueeMode::Replace,
            &HashSet::new(),
            &items_content,
            selection_rect,
        );
        assert_eq!(
            selection,
            HashSet::from([PathBuf::from(r"C:\root\item_25.txt")])
        );
    }

    #[test]
    fn marquee_modes_replace_toggle_and_add() {
        let rect = |y: f32| {
            egui::Rect::from_min_size(egui::pos2(0.0, y), Vec2::new(100.0, 20.0))
        };
        let items = vec![
            (PathBuf::from(r"C:\a"), rect(0.0)),
            (PathBuf::from(r"C:\b"), rect(30.0)),
            (PathBuf::from(r"C:\c"), rect(60.0)),
            (PathBuf::from(r"C:\d"), rect(90.0)),
        ];
        let selection_rect =
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 55.0));
        let base = HashSet::from([PathBuf::from(r"C:\b"), PathBuf::from(r"C:\d")]);

        let replace = marquee_selection_with_mode(
            MarqueeMode::Replace,
            &base,
            &items,
            selection_rect,
        );
        assert_eq!(
            replace,
            HashSet::from([PathBuf::from(r"C:\a"), PathBuf::from(r"C:\b")])
        );

        let add =
            marquee_selection_with_mode(MarqueeMode::Add, &base, &items, selection_rect);
        assert_eq!(
            add,
            HashSet::from([
                PathBuf::from(r"C:\a"),
                PathBuf::from(r"C:\b"),
                PathBuf::from(r"C:\d"),
            ])
        );

        let toggle =
            marquee_selection_with_mode(MarqueeMode::Toggle, &base, &items, selection_rect);
        assert_eq!(
            toggle,
            HashSet::from([PathBuf::from(r"C:\a"), PathBuf::from(r"C:\d")])
        );
    }

    #[test]
    fn marquee_autoscroll_vertical_clamps_and_speed_is_bounded() {
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0));
        let content = Vec2::new(400.0, 1000.0);
        let max_scroll = 700.0;

        // Zona central: no hay desplazamiento.
        assert_eq!(
            compute_marquee_autoscroll(
                egui::pos2(200.0, 150.0),
                viewport,
                Vec2::new(0.0, 100.0),
                content,
                false,
                1.0 / 60.0,
            ),
            None
        );

        // Borde inferior: avanza con velocidad acotada 180..=640 px/s y dt máximo 0.05.
        let down = compute_marquee_autoscroll(
            egui::pos2(200.0, 299.0),
            viewport,
            Vec2::new(0.0, 100.0),
            content,
            false,
            1.0,
        );
        let down = assert_some(down);
        assert!(down.y >= 100.0 + 180.0 * 0.05);
        assert!(down.y <= 100.0 + 640.0 * 0.05);
        assert_eq!(down.x, 0.0);

        // Borde superior: retrocede.
        let up = compute_marquee_autoscroll(
            egui::pos2(200.0, 1.0),
            viewport,
            Vec2::new(0.0, 100.0),
            content,
            false,
            1.0 / 60.0,
        );
        let up = assert_some(up);
        assert!(up.y < 100.0 && up.y >= 0.0);

        // Ya en el tope inferior o superior: sin cambios y sin repintado.
        assert_eq!(
            compute_marquee_autoscroll(
                egui::pos2(200.0, 299.0),
                viewport,
                Vec2::new(0.0, max_scroll),
                content,
                false,
                1.0 / 60.0,
            ),
            None
        );
        assert_eq!(
            compute_marquee_autoscroll(
                egui::pos2(200.0, 1.0),
                viewport,
                Vec2::new(0.0, 0.0),
                content,
                false,
                1.0 / 60.0,
            ),
            None
        );

        // Puntero fuera del viewport: sigue desplazando y queda clamp al máximo.
        let outside = compute_marquee_autoscroll(
            egui::pos2(200.0, 360.0),
            viewport,
            Vec2::new(0.0, max_scroll - 1.0),
            content,
            false,
            0.05,
        );
        assert_eq!(outside, Some(Vec2::new(0.0, max_scroll)));
    }

    #[test]
    fn marquee_autoscroll_horizontal_clamps_and_uses_x_axis() {
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0));
        let content = Vec2::new(1000.0, 300.0);
        let max_scroll = 600.0;

        assert_eq!(
            compute_marquee_autoscroll(
                egui::pos2(200.0, 150.0),
                viewport,
                Vec2::new(100.0, 0.0),
                content,
                true,
                1.0 / 60.0,
            ),
            None
        );

        let right = compute_marquee_autoscroll(
            egui::pos2(400.0, 150.0),
            viewport,
            Vec2::new(0.0, 0.0),
            content,
            true,
            1.0,
        );
        assert_eq!(right, Some(Vec2::new(640.0 * 0.05, 0.0)));

        let left = compute_marquee_autoscroll(
            egui::pos2(0.0, 150.0),
            viewport,
            Vec2::new(100.0, 0.0),
            content,
            true,
            1.0 / 60.0,
        );
        let left = assert_some(left);
        assert!(left.x < 100.0 && left.x >= 0.0);
        assert_eq!(left.y, 0.0);

        assert_eq!(
            compute_marquee_autoscroll(
                egui::pos2(399.0, 150.0),
                viewport,
                Vec2::new(max_scroll, 0.0),
                content,
                true,
                1.0 / 60.0,
            ),
            None
        );
        assert_eq!(
            compute_marquee_autoscroll(
                egui::pos2(1.0, 150.0),
                viewport,
                Vec2::new(0.0, 0.0),
                content,
                true,
                1.0 / 60.0,
            ),
            None
        );
        // Puntero fuera del borde derecho: clampa al máximo.
        assert_eq!(
            compute_marquee_autoscroll(
                egui::pos2(450.0, 150.0),
                viewport,
                Vec2::new(max_scroll - 1.0, 0.0),
                content,
                true,
                0.05,
            ),
            Some(Vec2::new(max_scroll, 0.0))
        );
    }

    fn assert_some<T>(value: Option<T>) -> T {
        match value {
            Some(value) => value,
            None => panic!("esperaba Some"),
        }
    }

    #[test]
    fn marquee_handle_uses_ctrl_shift_modes_and_keeps_selection_idle() {
        let ctx = egui::Context::default();
        let content = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0));
        let items = vec![
            (
                PathBuf::from(r"C:\root\a"),
                egui::Rect::from_min_size(egui::pos2(10.0, 60.0), Vec2::new(100.0, 20.0)),
            ),
            (
                PathBuf::from(r"C:\root\b"),
                egui::Rect::from_min_size(egui::pos2(10.0, 90.0), Vec2::new(100.0, 20.0)),
            ),
            (
                PathBuf::from(r"C:\root\c"),
                egui::Rect::from_min_size(egui::pos2(10.0, 420.0), Vec2::new(100.0, 20.0)),
            ),
        ];
        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        let press = |pos: egui::Pos2, modifiers: Modifiers| {
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers,
                },
            ]
        };
        let release = |pos: egui::Pos2| {
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]
        };
        let run_frame = |tab: &mut Tab, time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(content),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                tab.handle_marquee(ui, content, &items, 50.0);
            });
            output.textures_delta.clear();
        };

        // Ctrl: diferencia simétrica respecto a la base {b, c} al intersectar {a, b}.
        tab.selected = HashSet::from([
            PathBuf::from(r"C:\root\b"),
            PathBuf::from(r"C:\root\c"),
        ]);
        run_frame(&mut tab, 0.0, press(egui::pos2(300.0, 300.0), Modifiers::CTRL));
        run_frame(
            &mut tab,
            0.1,
            vec![egui::Event::PointerMoved(egui::pos2(50.0, 50.0))],
        );
        run_frame(&mut tab, 0.2, release(egui::pos2(50.0, 50.0)));
        assert_eq!(
            tab.selected,
            HashSet::from([
                PathBuf::from(r"C:\root\a"),
                PathBuf::from(r"C:\root\c"),
            ])
        );
        // Un frame en reposo no debe borrar la selección.
        run_frame(&mut tab, 0.3, Vec::new());
        assert_eq!(
            tab.selected,
            HashSet::from([
                PathBuf::from(r"C:\root\a"),
                PathBuf::from(r"C:\root\c"),
            ])
        );

        // Shift: añade a la base {c} los elementos intersectados {a, b}.
        run_frame(
            &mut tab,
            0.4,
            press(egui::pos2(300.0, 300.0), Modifiers::SHIFT),
        );
        run_frame(
            &mut tab,
            0.5,
            vec![egui::Event::PointerMoved(egui::pos2(50.0, 50.0))],
        );
        run_frame(&mut tab, 0.6, release(egui::pos2(50.0, 50.0)));
        assert_eq!(
            tab.selected,
            HashSet::from([
                PathBuf::from(r"C:\root\a"),
                PathBuf::from(r"C:\root\b"),
                PathBuf::from(r"C:\root\c"),
            ])
        );
    }

    #[test]
    fn marquee_geometry_20k_items_all_views() {
        use std::time::{Duration, Instant};

        const COUNT: usize = 20_000;
        const MIDDLE: usize = 10_000;
        const LIMIT: Duration = Duration::from_millis(5);

        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.set_entries(
            (0..COUNT)
                .map(|index| fake_entry(&format!(r"C:\root\item_{index:05}.txt"), false))
                .collect(),
        );
        assert_eq!(tab.visible.len(), COUNT);
        let expected_path = PathBuf::from(r"C:\root\item_10000.txt");

        let row_height = ROW_HEIGHT;
        let row_top = MIDDLE as f32 * row_height;
        let row_selection = egui::Rect::from_min_max(
            egui::pos2(0.0, row_top + 2.0),
            egui::pos2(400.0, row_top + row_height - 2.0),
        );
        let started = Instant::now();
        let row_items = tab.row_marquee_items_content(row_height, 400.0, row_selection);
        let row_elapsed = started.elapsed();
        assert_eq!(row_items.len(), 1);
        assert_eq!(row_items[0].0, expected_path);

        // Una sola columna con 20.000 filas: el recuadro solo debe recorrer las
        // filas geométricamente cercanas, no las 20.000.
        let list_rows_per_col = COUNT;
        let list_col_width = 180.0;
        let list_col_stride = 190.0;
        let list_row_height = ROW_HEIGHT;
        let list_top = MIDDLE as f32 * list_row_height;
        let list_selection = egui::Rect::from_min_max(
            egui::pos2(2.0, list_top + 2.0),
            egui::pos2(100.0, list_top + 20.0),
        );
        let started = Instant::now();
        let list_items = tab.list_marquee_items_content(
            list_rows_per_col,
            list_col_width,
            list_col_stride,
            list_row_height,
            list_selection,
        );
        let list_elapsed = started.elapsed();
        assert_eq!(list_items.len(), 1);
        assert_eq!(list_items[0].0, expected_path);

        let icon_columns = 8;
        let cell_width = 112.0;
        let cell_height = 122.0;
        let spacing = 16.0;
        let row_stride = cell_height + spacing;
        let target_row = MIDDLE / icon_columns;
        let target_col = MIDDLE % icon_columns;
        let icon_x = target_col as f32 * (cell_width + spacing);
        let icon_y = target_row as f32 * row_stride;
        let icon_selection = egui::Rect::from_min_max(
            egui::pos2(icon_x + 2.0, icon_y + 2.0),
            egui::pos2(icon_x + 80.0, icon_y + 20.0),
        );
        let started = Instant::now();
        let icon_items = tab.icon_marquee_items_content(
            icon_columns,
            cell_width,
            cell_height,
            spacing,
            icon_selection,
        );
        let icon_elapsed = started.elapsed();
        assert_eq!(icon_items.len(), 1);
        assert_eq!(icon_items[0].0, expected_path);

        eprintln!(
            "marquee geométrico 20k: row={row_elapsed:?}, list={list_elapsed:?}, icons={icon_elapsed:?}"
        );
        assert!(
            row_elapsed < LIMIT,
            "row_marquee_items_content tardó {row_elapsed:?}, límite {LIMIT:?}"
        );
        assert!(
            list_elapsed < LIMIT,
            "list_marquee_items_content tardó {list_elapsed:?}, límite {LIMIT:?}"
        );
        assert!(
            icon_elapsed < LIMIT,
            "icon_marquee_items_content tardó {icon_elapsed:?}, límite {LIMIT:?}"
        );
    }
}
