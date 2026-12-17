//! Vistas de archivos: detalles, lista, iconos y menús contextuales.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Margin, Modifiers, RichText, Sense, Stroke, Vec2,
};
use egui_extras::{Column, TableBuilder};

use crate::app::YexApp;
use crate::archive::ArchiveEntry;
use crate::config::{ColumnSettings, ViewMode};
use crate::fs_ops::EntryInfo;
use crate::i18n::Lang;
use crate::integrations::{self, AvailableIntegrations, IntegrationAction, TerminalShell};
use crate::state::tab::{
    ArchiveAction, ArchiveSortColumn, ContextAction, Marquee, SortColumn, Tab, TabAction,
    TabUiOptions, TrashAction, TrashSortColumn,
};
use crate::thumbnails::{self, ThumbnailCache};
use crate::trash_bin::{TrashEntry, TrashSize};
use crate::ui::icons::{
    ContextMenuIcon, paint_context_menu_icon, paint_entry_icon, paint_sort_indicator,
};
use crate::ui::theme::{border_color, content_bg, surface_raised};
use crate::util::{format_optional_datetime, format_size, path_key, same_volume};

const ROW_HEIGHT: f32 = 27.0;
const HEADER_HEIGHT: f32 = 30.0;

pub(crate) struct DragPayload {
    pub(crate) source_tab_id: u64,
    pub(crate) paths: Vec<PathBuf>,
}

fn drop_is_copy(ctx: &egui::Context, paths: &[PathBuf], target_dir: &Path) -> bool {
    ctx.input(|input| input.modifiers.ctrl)
        || paths.iter().any(|path| !same_volume(path, target_dir))
}

fn external_files_active(ctx: &egui::Context) -> bool {
    ctx.input(|input| !input.raw.hovered_files.is_empty())
}

fn external_pointer_over(ctx: &egui::Context, rect: egui::Rect) -> bool {
    ctx.input(|input| {
        input
            .pointer
            .hover_pos()
            .is_some_and(|position| rect.contains(position))
    })
}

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

fn paint_drop_target(painter: &egui::Painter, rect: egui::Rect) {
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
        let pinned_keys = self.pinned_path_keys();
        let integrations = self.available_integrations.clone();
        let tab_options = TabUiOptions {
            has_clipboard,
            hide_known_extensions,
            view_mode,
            columns: &columns,
            pinned: &pinned_keys,
            integrations: &integrations,
            lang: self.lang,
            trash_busy: self.trash_busy,
            archive_busy: self.archive_busy,
        };
        let dark_mode = self.dark_mode;
        let content = content_bg(dark_mode);
        let mut action: Option<TabAction> = None;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(content)
                    .inner_margin(Margin::symmetric(6, 6)),
            )
            .show(ui, |ui| {
                action = self.show_pane(ui, self.active_tab, &tab_options);
            });

        if let Some(action) = action {
            self.handle_tab_action_for(self.active_tab, action);
        }
    }

    pub(crate) fn show_pane(
        &mut self,
        ui: &mut egui::Ui,
        tab_index: usize,
        options: &TabUiOptions<'_>,
    ) -> Option<TabAction> {
        if tab_index >= self.tabs.len() {
            return None;
        }

        let pane_rect = ui.available_rect_before_wrap();

        let action = {
            let tab = &mut self.tabs[tab_index];
            tab.show(ui, options, &mut self.thumbnails)
        };
        if action.is_some() {
            return action;
        }

        let tab_id = self.tabs[tab_index].id;
        let current_dir = self.tabs[tab_index].current_dir().map(Path::to_path_buf)?;

        if external_files_active(ui.ctx()) && external_pointer_over(ui.ctx(), pane_rect) {
            let hovered_paths: Vec<PathBuf> = ui.input(|input| {
                input
                    .raw
                    .hovered_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect()
            });
            let copy = drop_is_copy(ui.ctx(), &hovered_paths, &current_dir);
            let painter = ui.painter();
            painter.rect_filled(
                pane_rect.shrink(2.0),
                egui::CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(64, 132, 235, 22),
            );
            painter.rect_stroke(
                pane_rect.shrink(2.0),
                egui::CornerRadius::same(6),
                Stroke::new(2.0, Color32::from_rgb(74, 144, 240)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                pane_rect.center_bottom() - Vec2::new(0.0, 14.0),
                Align2::CENTER_BOTTOM,
                options.lang.drop_hint(copy, &current_dir),
                FontId::proportional(12.0),
                ui.visuals().strong_text_color(),
            );
        }
        if let Some(paths) = external_drop_on_rect(ui.ctx(), pane_rect) {
            let copy = drop_is_copy(ui.ctx(), &paths, &current_dir);
            return Some(TabAction::ExternalDrop {
                paths,
                target_dir: current_dir,
                copy,
            });
        }

        if egui::DragAndDrop::has_payload_of_type::<DragPayload>(ui.ctx()) {
            let pane_response = ui.interact(
                pane_rect,
                ui.scope_id().with(("yex_pane_drop", tab_index)),
                Sense::hover(),
            );
            if let Some(payload) = egui::DragAndDrop::payload::<DragPayload>(ui.ctx())
                && payload.source_tab_id != tab_id
                && let Some(pos) = ui.input(|input| input.pointer.interact_pos())
                && pane_rect.contains(pos)
            {
                let painter = ui.painter();
                painter.rect_filled(
                    pane_rect.shrink(2.0),
                    egui::CornerRadius::same(6),
                    Color32::from_rgba_unmultiplied(64, 132, 235, 22),
                );
                painter.rect_stroke(
                    pane_rect.shrink(2.0),
                    egui::CornerRadius::same(6),
                    Stroke::new(2.0, Color32::from_rgb(74, 144, 240)),
                    egui::StrokeKind::Inside,
                );
            }
            if let Some(payload) = pane_response.dnd_release_payload::<DragPayload>()
                && payload.source_tab_id != tab_id
            {
                let copy = drop_is_copy(ui.ctx(), &payload.paths, &current_dir);
                return Some(TabAction::Drop {
                    source_tab_id: payload.source_tab_id,
                    paths: payload.paths.clone(),
                    target_dir: current_dir,
                    copy,
                });
            }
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

            return self.show_entries(ui, options, thumbnails);
        }

        if self.visible.is_empty() {
            return self.show_empty_state(ui, options);
        }

        self.show_entries(ui, options, thumbnails)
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
            self.selected.clear();
            self.anchor = None;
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
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let selection_fill = ui.visuals().selection.bg_fill;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let table_clip = ui.clip_rect();
        let table_left = content_rect.left();
        let table_right = content_rect.right();

        let entries = &self.trash_entries;
        let scroll_row = if self.scroll_to_selected {
            self.anchor.as_ref().and_then(|anchor| {
                self.visible.iter().position(|&index| {
                    entries
                        .get(index)
                        .is_some_and(|entry| &entry.id_key == anchor)
                })
            })
        } else {
            None
        };
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);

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

        if scroll_to_top {
            table = table.vertical_scroll_offset(0.0);
        } else if let Some(row) = scroll_row {
            table = table.scroll_to_row(row, Some(Align::Center));
        }

        let visible = &self.visible;
        let selected = &self.selected;
        let s = options.lang.strings();

        table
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

        self.scroll_to_selected = false;
        self.handle_marquee(
            ui,
            content_rect,
            &item_rects,
            content_rect.top() + HEADER_HEIGHT + 2.0,
        );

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
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let selection_fill = ui.visuals().selection.bg_fill;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let table_clip = ui.clip_rect();
        let table_left = content_rect.left();
        let table_right = content_rect.right();

        let entries = &self.archive_entries;
        let scroll_row = if self.scroll_to_selected {
            self.anchor.as_ref().and_then(|anchor| {
                self.visible.iter().position(|&index| {
                    entries
                        .get(index)
                        .is_some_and(|entry| &entry.virtual_path == anchor)
                })
            })
        } else {
            None
        };
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);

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

        if scroll_to_top {
            table = table.vertical_scroll_offset(0.0);
        } else if let Some(row) = scroll_row {
            table = table.scroll_to_row(row, Some(Align::Center));
        }

        let visible = &self.visible;
        let selected = &self.selected;
        let s = options.lang.strings();

        table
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

        self.scroll_to_selected = false;
        self.handle_marquee(
            ui,
            content_rect,
            &item_rects,
            content_rect.top() + HEADER_HEIGHT + 2.0,
        );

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
            ViewMode::Details => self.show_table(ui, options, thumbnails),
            ViewMode::List => self.show_list(ui, options, thumbnails),
            ViewMode::SmallIcons => self.show_icons(ui, options, thumbnails, false),
            ViewMode::LargeIcons => self.show_icons(ui, options, thumbnails, true),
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
            self.selected.clear();
            self.anchor = None;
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
    ) -> Option<TabAction> {
        let search_active = self.search.active;
        let mut sort_click: Option<SortColumn> = None;
        let mut row_click: Option<(usize, bool, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut context_action: Option<ContextAction> = None;
        let mut drop_action: Option<TabAction> = None;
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
        let content_rect = ui.available_rect_before_wrap();
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let selection_fill = ui.visuals().selection.bg_fill;
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;
        let table_clip = ui.clip_rect();
        let table_left = content_rect.left();
        let table_right = content_rect.right();

        let entries = if search_active {
            &self.search.results
        } else {
            &self.entries
        };
        let scroll_row = if self.scroll_to_selected {
            self.anchor.as_ref().and_then(|anchor| {
                self.visible.iter().position(|&index| {
                    entries
                        .get(index)
                        .is_some_and(|entry| &entry.path == anchor)
                })
            })
        } else {
            None
        };
        let scroll_to_top = std::mem::take(&mut self.scroll_to_top);

        let collect_marquee_rects =
            self.marquee.is_some() || ui.input(|input| input.pointer.primary_pressed() || input.pointer.primary_down());
        let mut table = TableBuilder::new(ui)
            .id_salt((
                "yex_table",
                self.id,
                search_active,
                columns.size,
                columns.modified,
                columns.created,
                columns.kind,
            ))
            .striped(false)
            .resizable(true)
            .sense(Sense::click_and_drag())
            .cell_layout(Layout::left_to_right(Align::Center))
            .cell_margin(Margin::symmetric(8, 3))
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .column(
                Column::remainder()
                    .at_least(if compact { 120.0 } else { 220.0 })
                    .clip(true),
            );
        if columns.size {
            table = table.column(
                Column::initial(if compact { 80.0 } else { 110.0 }).at_least(if compact {
                    65.0
                } else {
                    90.0
                }),
            );
        }
        if columns.modified {
            table = table.column(
                Column::initial(if compact { 150.0 } else { 230.0 }).at_least(if compact {
                    110.0
                } else {
                    190.0
                }),
            );
        }
        if columns.created {
            table = table.column(
                Column::initial(if compact { 150.0 } else { 230.0 }).at_least(if compact {
                    110.0
                } else {
                    190.0
                }),
            );
        }
        if columns.kind {
            table = table.column(
                Column::initial(if compact { 90.0 } else { 130.0 }).at_least(if compact {
                    70.0
                } else {
                    100.0
                }),
            );
        }

        if scroll_to_top {
            table = table.vertical_scroll_offset(0.0);
        } else if let Some(row) = scroll_row {
            table = table.scroll_to_row(row, Some(Align::Center));
        }

        let visible = &self.visible;
        let selected = &self.selected;
        let current_dir = self.current_dir().map(Path::to_path_buf)?;
        let row_height = if search_active { 36.0 } else { ROW_HEIGHT };

        let s = options.lang.strings();
        table
            .header(HEADER_HEIGHT, |mut header| {
                header.col(|ui| {
                    if sort_header(
                        ui,
                        s.col_name,
                        name_sort,
                        false,
                        columns,
                        options.lang,
                        &mut pending_columns,
                    ) {
                        sort_click = Some(SortColumn::Name);
                    }
                });
                if columns.size {
                    header.col(|ui| {
                        if sort_header(
                            ui,
                            s.col_size,
                            size_sort,
                            true,
                            columns,
                            options.lang,
                            &mut pending_columns,
                        ) {
                            sort_click = Some(SortColumn::Size);
                        }
                    });
                }
                if columns.modified {
                    header.col(|ui| {
                        if sort_header(
                            ui,
                            if compact {
                                s.col_modified_short
                            } else {
                                s.col_modified_long
                            },
                            modified_sort,
                            true,
                            columns,
                            options.lang,
                            &mut pending_columns,
                        ) {
                            sort_click = Some(SortColumn::Modified);
                        }
                    });
                }
                if columns.created {
                    header.col(|ui| {
                        if sort_header(
                            ui,
                            if compact {
                                s.col_created_short
                            } else {
                                s.col_created_long
                            },
                            created_sort,
                            true,
                            columns,
                            options.lang,
                            &mut pending_columns,
                        ) {
                            sort_click = Some(SortColumn::Created);
                        }
                    });
                }
                if columns.kind {
                    header.col(|ui| {
                        if sort_header(
                            ui,
                            s.col_kind,
                            kind_sort,
                            false,
                            columns,
                            options.lang,
                            &mut pending_columns,
                        ) {
                            sort_click = Some(SortColumn::Kind);
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(row_height, visible.len(), |mut row| {
                    let visible_position = row.index();
                    let Some(entry) = visible
                        .get(visible_position)
                        .and_then(|&index| entries.get(index))
                    else {
                        return;
                    };

                    let display_name =
                        display_file_name(&entry.name, entry.is_dir, options.hide_known_extensions);
                    let is_selected = selected.contains(&entry.path);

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

                        ui.horizontal(|ui| {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            paint_entry_visual(
                                ui.ctx(),
                                ui.painter(),
                                icon_rect,
                                entry,
                                ui.visuals().dark_mode,
                                thumbnails,
                                false,
                            );
                            if search_active && let Some(location) = &entry.relative_location {
                                ui.vertical(|ui| {
                                    let name_response = ui.add(
                                        egui::Label::new(display_name.clone())
                                            .truncate()
                                            .selectable(false),
                                    );
                                    name_response.on_hover_text(entry.path.display().to_string());
                                    ui.add(
                                        egui::Label::new(RichText::new(location).size(10.5).weak())
                                            .truncate()
                                            .selectable(false),
                                    )
                                    .on_hover_text(entry.path.display().to_string());
                                });
                            } else {
                                let response = ui.add(
                                    egui::Label::new(display_name.as_str())
                                        .truncate()
                                        .selectable(false),
                                );
                                response.on_hover_ui(|ui| {
                                    ui.label(entry.path.display().to_string());
                                });
                            }
                        });
                    });

                    if columns.size {
                        row.col(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if entry.is_dir {
                                    ui.weak("—");
                                } else {
                                    ui.monospace(format_size(entry.size));
                                }
                            });
                        });
                    }

                    if columns.modified {
                        row.col(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let text = RichText::new(format_optional_datetime(entry.modified))
                                    .monospace();
                                if entry.modified.is_some() {
                                    ui.label(text);
                                } else {
                                    ui.label(text.weak());
                                }
                            });
                        });
                    }

                    if columns.created {
                        row.col(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let text = RichText::new(format_optional_datetime(entry.created))
                                    .monospace();
                                if entry.created.is_some() {
                                    ui.label(text);
                                } else {
                                    ui.label(text.weak());
                                }
                            });
                        });
                    }

                    if columns.kind {
                        row.col(|ui| {
                            ui.label(entry_kind_label(entry, options.lang));
                        });
                    }

                    let response = row.response();
                    if collect_marquee_rects {
                        item_rects.push((entry.path.clone(), response.rect));
                    }
                    if response.double_clicked() {
                        row_click = Some((visible_position, true, modifiers));
                    } else if response.clicked() {
                        row_click = Some((visible_position, false, modifiers));
                    }

                    let row_is_selected = selected.contains(&entry.path);
                    if response.drag_started() {
                        let paths = if row_is_selected {
                            selected.iter().cloned().collect()
                        } else {
                            vec![entry.path.clone()]
                        };
                        response.dnd_set_drag_payload(DragPayload {
                            source_tab_id: self.id,
                            paths,
                        });
                    }
                    if entry.is_dir {
                        if external_files_active(&response.ctx)
                            && external_pointer_over(&response.ctx, response.rect)
                        {
                            paint_drop_target(
                                &response.ctx.layer_painter(response.layer_id),
                                response.rect,
                            );
                        }
                        if let Some(paths) = external_drop_on_rect(&response.ctx, response.rect) {
                            let copy = drop_is_copy(&response.ctx, &paths, &entry.path);
                            drop_action = Some(TabAction::ExternalDrop {
                                paths,
                                target_dir: entry.path.clone(),
                                copy,
                            });
                        }
                        if let Some(payload) = response.dnd_hover_payload::<DragPayload>()
                            && payload.source_tab_id != self.id
                        {
                            paint_drop_target(
                                &response.ctx.layer_painter(response.layer_id),
                                response.rect,
                            );
                        }
                        if let Some(payload) = response.dnd_release_payload::<DragPayload>()
                            && payload.source_tab_id != self.id
                        {
                            let copy = drop_is_copy(&response.ctx, &payload.paths, &entry.path);
                            drop_action = Some(TabAction::Drop {
                                source_tab_id: payload.source_tab_id,
                                paths: payload.paths.clone(),
                                target_dir: entry.path.clone(),
                                copy,
                            });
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
                });
            });

        self.scroll_to_selected = false;
        self.handle_marquee(
            ui,
            content_rect,
            &item_rects,
            content_rect.top() + HEADER_HEIGHT + 2.0,
        );

        if let Some(action) = drop_action {
            return Some(action);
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
        if let Some(columns) = pending_columns {
            return Some(TabAction::SetColumns(columns));
        }

        None
    }

    pub(crate) fn show_list(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
    ) -> Option<TabAction> {
        let search_active = self.search.active;
        let mut row_click: Option<(usize, bool, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut context_action: Option<ContextAction> = None;
        let mut drop_action: Option<TabAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let current_dir = self.current_dir().map(Path::to_path_buf)?;
        let selected = &self.selected;
        let entries = if search_active {
            &self.search.results
        } else {
            &self.entries
        };
        let content_rect = ui.available_rect_before_wrap();
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();
        let scroll_offset = self.scroll_offset_for_row(ROW_HEIGHT);

        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("yex_list", self.id, search_active))
            .auto_shrink([false, false]);
        if let Some(offset) = scroll_offset {
            scroll = scroll.vertical_scroll_offset(offset);
        }

        scroll.show_rows(ui, ROW_HEIGHT, self.visible.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for position in range {
                let Some(entry) = self
                    .visible
                    .get(position)
                    .and_then(|&index| entries.get(index))
                else {
                    continue;
                };
                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), ROW_HEIGHT),
                    Sense::click_and_drag(),
                );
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
                } else if position % 2 == 1 {
                    painter.rect_filled(rect, egui::CornerRadius::ZERO, visuals.faint_bg_color);
                }

                let color = if is_selected {
                    visuals.selection.stroke.color
                } else {
                    visuals.text_color()
                };
                let icon_rect = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 17.0, rect.center().y),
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
                let show_size = rect.width() > 430.0;
                let show_modified = rect.width() > 700.0;
                let right_limit = if show_modified {
                    rect.right() - 335.0
                } else if show_size {
                    rect.right() - 175.0
                } else {
                    rect.right() - 10.0
                };
                let name_rect = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + 32.0, rect.top()),
                    egui::pos2(right_limit.max(rect.left() + 40.0), rect.bottom()),
                );
                painter.with_clip_rect(name_rect).text(
                    name_rect.left_center(),
                    Align2::LEFT_CENTER,
                    display_name,
                    FontId::proportional(13.0),
                    color,
                );
                if show_size {
                    let x = if show_modified {
                        rect.right() - 185.0
                    } else {
                        rect.right() - 10.0
                    };
                    let size_text = if entry.is_dir {
                        "—".to_owned()
                    } else {
                        format_size(entry.size)
                    };
                    painter.text(
                        egui::pos2(x, rect.center().y),
                        Align2::RIGHT_CENTER,
                        size_text,
                        FontId::monospace(12.0),
                        visuals.weak_text_color(),
                    );
                }
                if show_modified {
                    painter.text(
                        egui::pos2(rect.right() - 10.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        format_optional_datetime(entry.modified),
                        FontId::monospace(11.0),
                        visuals.weak_text_color(),
                    );
                }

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
                if response.drag_started() {
                    let paths = if row_is_selected {
                        selected.iter().cloned().collect()
                    } else {
                        vec![entry.path.clone()]
                    };
                    response.dnd_set_drag_payload(DragPayload {
                        source_tab_id: self.id,
                        paths,
                    });
                }
                if entry.is_dir {
                    if external_files_active(ui.ctx()) && external_pointer_over(ui.ctx(), rect) {
                        paint_drop_target(ui.painter(), rect);
                    }
                    if let Some(paths) = external_drop_on_rect(ui.ctx(), rect) {
                        let copy = drop_is_copy(ui.ctx(), &paths, &entry.path);
                        drop_action = Some(TabAction::ExternalDrop {
                            paths,
                            target_dir: entry.path.clone(),
                            copy,
                        });
                    }
                    if let Some(payload) = response.dnd_hover_payload::<DragPayload>()
                        && payload.source_tab_id != self.id
                    {
                        paint_drop_target(ui.painter(), rect);
                    }
                    if let Some(payload) = response.dnd_release_payload::<DragPayload>()
                        && payload.source_tab_id != self.id
                    {
                        let copy = drop_is_copy(ui.ctx(), &payload.paths, &entry.path);
                        drop_action = Some(TabAction::Drop {
                            source_tab_id: payload.source_tab_id,
                            paths: payload.paths.clone(),
                            target_dir: entry.path.clone(),
                            copy,
                        });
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
        });

        self.scroll_to_selected = false;
        self.handle_marquee(ui, content_rect, &item_rects, content_rect.top());

        if let Some(action) = drop_action {
            return Some(action);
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
        large: bool,
    ) -> Option<TabAction> {
        let search_active = self.search.active;
        let mut row_click: Option<(usize, bool, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut context_action: Option<ContextAction> = None;
        let mut drop_action: Option<TabAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let current_dir = self.current_dir().map(Path::to_path_buf)?;
        let selected = &self.selected;
        let entries = if search_active {
            &self.search.results
        } else {
            &self.entries
        };

        let spacing = 8.0;
        let cell_width = if large { 150.0 } else { 176.0 };
        let cell_height = if large { 148.0 } else { 40.0 };
        let row_height = cell_height + spacing;
        let available = (ui.available_width() - 18.0).max(cell_width);
        let columns = (((available + spacing) / (cell_width + spacing)).floor() as usize).max(1);
        let total_rows = self.visible.len().div_ceil(columns);
        let content_rect = ui.available_rect_before_wrap();
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();

        let scroll_offset = if self.scroll_to_selected {
            self.anchor.as_ref().and_then(|anchor| {
                let position = self.visible.iter().position(|&index| {
                    entries
                        .get(index)
                        .is_some_and(|entry| &entry.path == anchor)
                })?;
                Some((position / columns) as f32 * row_height)
            })
        } else {
            None
        };

        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("yex_icons", self.id, search_active, large))
            .auto_shrink([false, false]);
        if let Some(offset) = scroll_offset {
            scroll = scroll.vertical_scroll_offset(offset);
        }

        scroll.show_rows(ui, row_height, total_rows, |ui, row_range| {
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

                        if large {
                            let thumb_area = egui::Rect::from_center_size(
                                egui::pos2(rect.center().x, rect.top() + 52.0),
                                Vec2::splat(92.0),
                            );
                            let mut painted_thumbnail = false;
                            if !entry.is_dir && thumbnails::is_thumbnailable(&entry.name) {
                                thumbnails.request(ui.ctx(), &entry.path);
                                if let Some(texture) = thumbnails.texture(&entry.path) {
                                    let texture_size = texture.resolution_vec2();
                                    let scale = (thumb_area.width() / texture_size.x)
                                        .min(thumb_area.height() / texture_size.y)
                                        .min(1.0);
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
                                }
                            }
                            if !painted_thumbnail {
                                paint_entry_visual(
                                    ui.ctx(),
                                    &painter,
                                    egui::Rect::from_center_size(
                                        thumb_area.center(),
                                        Vec2::splat(58.0),
                                    ),
                                    entry,
                                    visuals.dark_mode,
                                    thumbnails,
                                    true,
                                );
                            }

                            let name_area = egui::Rect::from_min_max(
                                egui::pos2(rect.left() + 5.0, rect.top() + 103.0),
                                egui::pos2(rect.right() - 5.0, rect.bottom() - 18.0),
                            );
                            let galley = painter.layout(
                                display_name,
                                FontId::proportional(12.5),
                                color,
                                name_area.width(),
                            );
                            painter.with_clip_rect(name_area).galley(
                                name_area.left_top(),
                                galley,
                                color,
                            );
                            let size_text = if entry.is_dir {
                                options.lang.strings().kind_folder.to_owned()
                            } else {
                                format_size(entry.size)
                            };
                            painter.text(
                                egui::pos2(rect.center().x, rect.bottom() - 5.0),
                                Align2::CENTER_BOTTOM,
                                size_text,
                                FontId::proportional(10.5),
                                visuals.weak_text_color(),
                            );
                        } else {
                            let icon_rect = egui::Rect::from_center_size(
                                egui::pos2(rect.left() + 16.0, rect.center().y),
                                Vec2::splat(20.0),
                            );
                            paint_entry_visual(
                                ui.ctx(),
                                &painter,
                                icon_rect,
                                entry,
                                visuals.dark_mode,
                                thumbnails,
                                false,
                            );
                            let name_area = egui::Rect::from_min_max(
                                egui::pos2(rect.left() + 31.0, rect.top()),
                                egui::pos2(rect.right() - 6.0, rect.bottom()),
                            );
                            painter.with_clip_rect(name_area).text(
                                name_area.left_center(),
                                Align2::LEFT_CENTER,
                                display_name,
                                FontId::proportional(12.5),
                                color,
                            );
                        }

                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, &entry.name)
                        });
                        let row_is_selected = selected.contains(&entry.path);
                        response
                            .clone()
                            .on_hover_text(entry.path.display().to_string());
                        if response.drag_started() {
                            let paths = if row_is_selected {
                                selected.iter().cloned().collect()
                            } else {
                                vec![entry.path.clone()]
                            };
                            response.dnd_set_drag_payload(DragPayload {
                                source_tab_id: self.id,
                                paths,
                            });
                        }
                        if entry.is_dir {
                            if external_files_active(ui.ctx())
                                && external_pointer_over(ui.ctx(), rect)
                            {
                                paint_drop_target(ui.painter(), rect);
                            }
                            if let Some(paths) = external_drop_on_rect(ui.ctx(), rect) {
                                let copy = drop_is_copy(ui.ctx(), &paths, &entry.path);
                                drop_action = Some(TabAction::ExternalDrop {
                                    paths,
                                    target_dir: entry.path.clone(),
                                    copy,
                                });
                            }
                            if let Some(payload) = response.dnd_hover_payload::<DragPayload>()
                                && payload.source_tab_id != self.id
                            {
                                paint_drop_target(ui.painter(), rect);
                            }
                            if let Some(payload) = response.dnd_release_payload::<DragPayload>()
                                && payload.source_tab_id != self.id
                            {
                                let copy = drop_is_copy(ui.ctx(), &payload.paths, &entry.path);
                                drop_action = Some(TabAction::Drop {
                                    source_tab_id: payload.source_tab_id,
                                    paths: payload.paths.clone(),
                                    target_dir: entry.path.clone(),
                                    copy,
                                });
                            }
                        }
                        if response.double_clicked() {
                            row_click = Some((position, true, modifiers));
                        } else if response.clicked() {
                            row_click = Some((position, false, modifiers));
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

        self.scroll_to_selected = false;
        self.handle_marquee(ui, content_rect, &item_rects, content_rect.top());

        if let Some(action) = drop_action {
            return Some(action);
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

    pub(crate) fn scroll_offset_for_row(&self, row_height: f32) -> Option<f32> {
        if !self.scroll_to_selected {
            return None;
        }
        let anchor = self.anchor.as_ref()?;
        let entries = self.active_entries();
        let position = self.visible.iter().position(|&index| {
            entries
                .get(index)
                .is_some_and(|entry| &entry.path == anchor)
        })?;
        Some(position as f32 * row_height)
    }

    pub(crate) fn handle_marquee(
        &mut self,
        ui: &egui::Ui,
        content_rect: egui::Rect,
        items: &[(PathBuf, egui::Rect)],
        header_bottom: f32,
    ) {
        let (pressed, down, released, pointer_pos, ctrl) = ui.input(|input| {
            (
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.pointer.primary_released(),
                input
                    .pointer
                    .interact_pos()
                    .or_else(|| input.pointer.latest_pos()),
                input.modifiers.ctrl,
            )
        });

        if self.marquee.is_none()
            && pressed
            && let Some(pos) = pointer_pos
            && content_rect.contains(pos)
            && pos.y >= header_bottom
            && pos.x <= content_rect.right() - 18.0
            && !items.iter().any(|(_, rect)| rect.contains(pos))
            && ui
                .ctx()
                .layer_id_at(pos)
                .is_none_or(|layer| layer == ui.layer_id())
        {
            self.marquee = Some(Marquee {
                start: pos,
                current: pos,
                dragging: false,
                base: ctrl.then(|| self.selected.clone()),
            });
        }

        let Some(mut marquee) = self.marquee.take() else {
            return;
        };

        let pointer_in_view = pointer_pos.is_some_and(|pos| {
            content_rect.contains(pos)
                && ui
                    .ctx()
                    .layer_id_at(pos)
                    .is_none_or(|layer| layer == ui.layer_id())
        });
        if let Some(pos) = pointer_pos
            && pointer_in_view
        {
            marquee.current = pos;
            if marquee.start.distance(pos) > 3.0 {
                marquee.dragging = true;
            }
        }

        if marquee.dragging {
            let selection_rect = egui::Rect::from_two_pos(marquee.start, marquee.current);
            let selection = marquee_selection(&marquee.base, items, selection_rect);
            self.anchor = items
                .iter()
                .find(|(path, rect)| rect.intersects(selection_rect) && selection.contains(path))
                .map(|(path, _)| path.clone());
            self.selected = selection;

            let painter = ui.painter().with_clip_rect(content_rect);
            painter.rect_filled(
                selection_rect,
                egui::CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(64, 132, 235, 48),
            );
            painter.rect_stroke(
                selection_rect,
                egui::CornerRadius::ZERO,
                Stroke::new(1.0, Color32::from_rgb(74, 144, 240)),
                egui::StrokeKind::Inside,
            );
        }

        if released {
            if !marquee.dragging {
                self.selected.clear();
                self.anchor = None;
            }
        } else if down || pressed {
            self.marquee = Some(marquee);
        }
    }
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

#[allow(clippy::too_many_arguments)]
fn sort_header(
    ui: &mut egui::Ui,
    label: &str,
    sorted: Option<bool>,
    right_aligned: bool,
    columns: ColumnSettings,
    lang: Lang,
    pending_columns: &mut Option<ColumnSettings>,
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

pub(crate) fn marquee_selection(
    base: &Option<HashSet<PathBuf>>,
    items: &[(PathBuf, egui::Rect)],
    selection_rect: egui::Rect,
) -> HashSet<PathBuf> {
    let mut selection = base.clone().unwrap_or_default();
    for (path, rect) in items {
        if rect.intersects(selection_rect) {
            selection.insert(path.clone());
        }
    }
    selection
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
                lang, integrations: &integrations, columns: &columns, pinned: &pinned,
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
}
