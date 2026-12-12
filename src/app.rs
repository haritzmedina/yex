use std::cmp::Ordering;
use std::collections::HashSet;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::SystemTime;

use chrono::{DateTime, Local};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Key, Layout, Margin, Modifiers, RichText, Sense, Stroke,
    TextStyle, Vec2,
};
use egui_extras::{Column, TableBuilder};
use globset::GlobMatcher;

use crate::config::{ColumnSettings, Config, IntegrationEntry, ThemeMode, ViewMode};
use crate::fs_ops::{
    self, DriveInfo, EntryInfo, FsMessage, OperationOutcome, PropertiesData, TransferMode,
    VisibilityOptions,
};
use crate::integrations::{
    self, AvailableIntegrations, DetectedIntegrations, IntegrationAction, IntegrationMessage,
    TerminalShell,
};
use crate::preview::{self, PreviewContent, PreviewData, PreviewMessage};
use crate::search::{self, SearchMessage, SearchTask};
use crate::thumbnails::{self, ThumbnailCache};

const ROW_HEIGHT: f32 = 24.0;
const HEADER_HEIGHT: f32 = 26.0;
const FILTER_WIDTH: f32 = 230.0;
const SIDEBAR_WIDTH: f32 = 224.0;

pub struct HexplorerApp {
    ctx: egui::Context,
    config: Config,
    tabs: Vec<Tab>,
    active_tab: usize,
    split_view: bool,
    secondary_tab: usize,
    focused_left: bool,
    next_tab_id: u64,
    next_request_id: u64,
    fs_tx: Sender<FsMessage>,
    fs_rx: Receiver<FsMessage>,
    drives: Vec<DriveInfo>,
    drives_loading: bool,
    quick_links: Vec<QuickLink>,
    favorites: Vec<QuickLink>,
    notice: Option<Notice>,
    dark_mode: bool,
    system_dark: bool,
    settings_open: bool,
    importing_pins: bool,
    file_clipboard: Option<FileClipboard>,
    active_operation: Option<OperationState>,
    next_operation_id: u64,
    dialog: Option<Dialog>,
    search_tx: Sender<SearchMessage>,
    search_rx: Receiver<SearchMessage>,
    preview_tx: Sender<PreviewMessage>,
    preview_rx: Receiver<PreviewMessage>,
    preview: PreviewState,
    next_preview_request_id: u64,
    thumbnails: ThumbnailCache,
    properties: Option<PropertiesState>,
    next_properties_request_id: u64,
    integration_tx: Sender<IntegrationMessage>,
    integration_rx: Receiver<IntegrationMessage>,
    detecting_integrations: bool,
    detecting_integrations_manual: bool,
    available_integrations: AvailableIntegrations,
    defender_scanning: bool,
    defender_result: Option<DefenderResultState>,
}

impl HexplorerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let config = Config::load();
        let system_dark = detect_system_dark();
        let dark_mode = effective_dark(config.theme, system_dark);
        apply_theme(&ctx, dark_mode);

        let (fs_tx, fs_rx) = mpsc::channel();
        let (search_tx, search_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();
        let (integration_tx, integration_rx) = mpsc::channel();
        let favorites = favorites_from_config(&config);
        let available_integrations = AvailableIntegrations::from_config(&config.integrations);

        let mut app = Self {
            ctx,
            config,
            tabs: Vec::new(),
            active_tab: 0,
            split_view: false,
            secondary_tab: 0,
            focused_left: true,
            next_tab_id: 1,
            next_request_id: 1,
            fs_tx,
            fs_rx,
            drives: Vec::new(),
            drives_loading: false,
            quick_links: default_quick_links(),
            favorites,
            notice: None,
            dark_mode,
            system_dark,
            settings_open: false,
            importing_pins: false,
            file_clipboard: None,
            active_operation: None,
            next_operation_id: 1,
            dialog: None,
            search_tx,
            search_rx,
            preview_tx,
            preview_rx,
            preview: PreviewState::default(),
            next_preview_request_id: 1,
            thumbnails: ThumbnailCache::new(),
            properties: None,
            next_properties_request_id: 1,
            integration_tx,
            integration_rx,
            detecting_integrations: false,
            detecting_integrations_manual: false,
            available_integrations,
            defender_scanning: false,
            defender_result: None,
        };

        let initial = initial_directory();
        app.open_new_tab(initial);
        app.request_drives();
        app.start_integration_detection(false);
        app
    }

    fn active(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    fn open_new_tab(&mut self, path: PathBuf) {
        let tab_id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.wrapping_add(1);

        self.tabs.push(Tab::new(tab_id, path.clone()));
        self.active_tab = self.tabs.len() - 1;
        let tab_index = self.active_tab;
        self.load_tab(tab_index, path, false);
    }

    fn new_tab(&mut self) {
        let path = self
            .tabs
            .get(self.active_tab)
            .map(|tab| tab.current_dir.clone())
            .unwrap_or_else(initial_directory);
        self.open_new_tab(path);
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }

        if self.tabs.len() == 1 {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        let closing_active = index == self.active_tab;
        let closing_secondary = self.split_view && index == self.secondary_tab;
        let old_active = self.active_tab;
        let old_secondary = self.secondary_tab;

        if let Some(tab) = self.tabs.get_mut(index) {
            tab.cancel_search();
        }
        self.tabs.remove(index);

        if !self.split_view {
            if old_active > index {
                self.active_tab = old_active - 1;
            } else if closing_active {
                self.active_tab = index.min(self.tabs.len() - 1);
            }
            return;
        }

        let adjust = |value: usize| if value > index { value - 1 } else { value };
        let new_active = adjust(old_active);
        let new_secondary = adjust(old_secondary);

        if self.tabs.len() < 2 {
            self.split_view = false;
            self.focused_left = true;
            self.active_tab = 0;
            self.secondary_tab = 0;
            return;
        }

        if closing_active {
            self.active_tab = (0..self.tabs.len())
                .find(|&candidate| candidate != new_secondary)
                .unwrap_or(0);
            self.secondary_tab = new_secondary;
        } else if closing_secondary {
            self.active_tab = new_active;
            self.secondary_tab = (0..self.tabs.len())
                .find(|&candidate| candidate != new_active)
                .unwrap_or(0);
        } else {
            self.active_tab = new_active;
            self.secondary_tab = new_secondary;
        }

        if self.active_tab == self.secondary_tab {
            if let Some(candidate) = (0..self.tabs.len()).find(|&i| i != self.active_tab) {
                self.secondary_tab = candidate;
            } else {
                self.split_view = false;
                self.focused_left = true;
            }
        }
    }

    fn cycle_tab(&mut self, forward: bool) {
        if self.tabs.len() <= 1 {
            return;
        }

        let len = self.tabs.len();
        let delta = if forward { 1 } else { -1 };
        let mut candidate = self.active_tab;

        for _ in 0..len {
            candidate = (candidate as isize + delta).rem_euclid(len as isize) as usize;
            if candidate == self.active_tab {
                break;
            }
            if !self.split_view || candidate != self.secondary_tab {
                self.active_tab = candidate;
                return;
            }
        }

        if self.split_view {
            self.focus_pane(!self.focused_left);
        }
    }

    fn pane_tabs(&self) -> (usize, usize) {
        if !self.split_view {
            (self.active_tab, self.active_tab)
        } else if self.focused_left {
            (self.active_tab, self.secondary_tab)
        } else {
            (self.secondary_tab, self.active_tab)
        }
    }

    fn focus_pane(&mut self, left: bool) {
        if !self.split_view {
            self.focused_left = true;
            return;
        }
        if self.focused_left != left {
            std::mem::swap(&mut self.active_tab, &mut self.secondary_tab);
            self.focused_left = left;
        }
    }

    fn toggle_split(&mut self) {
        if self.split_view {
            self.split_view = false;
            self.focused_left = true;
            self.secondary_tab = self.active_tab;
            return;
        }

        if self.tabs.len() >= 2 {
            self.secondary_tab = (self.active_tab + 1) % self.tabs.len();
        } else {
            let original = self.active_tab;
            let path = self
                .tabs
                .get(original)
                .map(|tab| tab.current_dir.clone())
                .unwrap_or_else(initial_directory);
            self.open_new_tab(path);
            let new_tab = self.active_tab;
            self.active_tab = original;
            self.secondary_tab = new_tab;
        }

        self.split_view = true;
        self.focused_left = true;
    }

    fn reload_tab(&mut self, tab_index: usize) {
        let Some(path) = self.tabs.get(tab_index).map(|tab| tab.current_dir.clone()) else {
            return;
        };
        self.load_tab(tab_index, path, false);
    }

    fn navigate_tab(&mut self, tab_index: usize, path: PathBuf) {
        self.load_tab(tab_index, path, true);
    }

    /// Inicia una carga en segundo plano. Las respuestas antiguas se descartan
    /// comparando el id de petición guardado en la pestaña.
    fn load_tab(&mut self, tab_index: usize, path: PathBuf, push_history: bool) {
        if tab_index >= self.tabs.len() {
            return;
        }

        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);

        let tab_id = self.tabs[tab_index].id;

        {
            let tab = &mut self.tabs[tab_index];

            if tab.history.is_empty() {
                tab.history.push(path.clone());
                tab.history_index = 0;
            } else if push_history && path != tab.current_dir {
                let keep = (tab.history_index + 1).min(tab.history.len());
                tab.history.truncate(keep);
                tab.history.push(path.clone());
                tab.history_index = tab.history.len() - 1;
            }

            tab.current_dir = path.clone();
            tab.path_input = path.display().to_string();
            tab.entries.clear();
            tab.order.clear();
            tab.visible.clear();
            tab.selected.clear();
            tab.anchor = None;
            tab.filter.clear();
            tab.filter_lower.clear();
            tab.filter_glob = None;
            tab.loading = true;
            tab.error = None;
            tab.scroll_to_selected = false;
            tab.scroll_to_top = false;
            tab.marquee = None;
            tab.cancel_search();
            tab.search = SearchState::default();
            tab.pending_request = Some(request_id);
        }

        self.notice = None;
        fs_ops::spawn_load_dir(
            self.ctx.clone(),
            self.fs_tx.clone(),
            tab_id,
            request_id,
            path,
            self.visibility_options(),
        );
    }

    fn navigate_active(&mut self, path: PathBuf) {
        self.load_tab(self.active_tab, path, true);
    }

    fn reload_active(&mut self) {
        let path = self.active().current_dir.clone();
        self.load_tab(self.active_tab, path, false);
    }

    fn go_back(&mut self) {
        let tab = self.active();
        if tab.history_index == 0 {
            return;
        }

        let new_index = tab.history_index - 1;
        let Some(path) = tab.history.get(new_index).cloned() else {
            return;
        };

        self.active_mut().history_index = new_index;
        self.load_tab(self.active_tab, path, false);
    }

    fn go_forward(&mut self) {
        let tab = self.active();
        let new_index = tab.history_index + 1;
        let Some(path) = tab.history.get(new_index).cloned() else {
            return;
        };

        self.active_mut().history_index = new_index;
        self.load_tab(self.active_tab, path, false);
    }

    fn go_up(&mut self) {
        let Some(parent) = self.active().current_dir.parent().map(Path::to_path_buf) else {
            return;
        };
        self.navigate_active(parent);
    }

    fn open_entry(&mut self, path: PathBuf, is_dir: bool) {
        if is_dir {
            self.navigate_active(path);
        } else {
            self.notice = None;
            fs_ops::spawn_open_path(self.ctx.clone(), self.fs_tx.clone(), path);
        }
    }

    fn request_drives(&mut self) {
        if self.drives_loading {
            return;
        }
        self.drives_loading = true;
        fs_ops::spawn_load_drives(self.ctx.clone(), self.fs_tx.clone());
    }

    fn import_windows_pins(&mut self) {
        if self.importing_pins {
            return;
        }
        self.importing_pins = true;
        fs_ops::spawn_import_windows_pins(self.ctx.clone(), self.fs_tx.clone());
    }

    fn poll_fs_messages(&mut self) {
        while let Ok(message) = self.fs_rx.try_recv() {
            match message {
                FsMessage::WindowsPinsImported { result } => {
                    self.importing_pins = false;
                    match result {
                        Ok(paths) => {
                            let before = self.config.favorites.len();
                            for path in paths {
                                if !self
                                    .config
                                    .favorites
                                    .iter()
                                    .any(|pinned| same_path(pinned, &path))
                                {
                                    self.config.favorites.push(path);
                                }
                            }
                            let added = self.config.favorites.len() - before;
                            if added > 0 {
                                self.favorites = favorites_from_config(&self.config);
                                self.config.save_async();
                                self.set_notice(
                                    format!("{} acceso(s) importados desde Windows.", added),
                                    false,
                                );
                            } else {
                                self.set_notice(
                                    "No se encontraron accesos nuevos para importar.",
                                    false,
                                );
                            }
                        }
                        Err(error) => self.set_error(error),
                    }
                }
                FsMessage::PropertiesLoaded { request_id, result } => {
                    let Some(properties) = &mut self.properties else {
                        continue;
                    };
                    if properties.request_id != request_id {
                        continue;
                    }

                    properties.loading = false;
                    match result {
                        Ok(data) => {
                            properties.error = None;
                            properties.data = Some(data);
                        }
                        Err(error) => {
                            properties.data = None;
                            properties.error = Some(error);
                        }
                    }
                }
                FsMessage::DirectoryLoaded {
                    tab_id,
                    request_id,
                    result,
                } => {
                    let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                        continue;
                    };
                    if tab.pending_request != Some(request_id) {
                        continue;
                    }

                    tab.pending_request = None;
                    tab.loading = false;
                    match result {
                        Ok(entries) => {
                            tab.error = None;
                            tab.set_entries(entries);
                        }
                        Err(error) => {
                            tab.entries.clear();
                            tab.order.clear();
                            tab.visible.clear();
                            tab.selected.clear();
                            tab.anchor = None;
                            tab.error = Some(error);
                        }
                    }
                }
                FsMessage::DrivesLoaded { drives } => {
                    self.drives = drives;
                    self.drives_loading = false;
                }
                FsMessage::OpenFinished { error } => {
                    if let Some(error) = error {
                        self.notice = Some(Notice {
                            text: error,
                            is_error: true,
                        });
                    }
                }
                FsMessage::OperationProgress { op_id, done, total } => {
                    if let Some(operation) = &mut self.active_operation
                        && operation.id == op_id
                    {
                        operation.done = done;
                        operation.total = total;
                    }
                }
                FsMessage::OperationFinished { op_id, outcome } => {
                    let Some(operation) = self.active_operation.take() else {
                        continue;
                    };
                    if operation.id != op_id {
                        self.active_operation = Some(operation);
                        continue;
                    }

                    let success = outcome.error.is_none() && outcome.errors.is_empty();
                    if success {
                        if operation.clear_clipboard_on_success {
                            self.file_clipboard = None;
                        }
                        if !operation.prune_clipboard_paths.is_empty()
                            && let Some(clipboard) = &mut self.file_clipboard
                        {
                            clipboard.paths.retain(|path| {
                                !operation
                                    .prune_clipboard_paths
                                    .iter()
                                    .any(|removed| same_path(path, removed))
                            });
                            if clipboard.paths.is_empty() {
                                self.file_clipboard = None;
                            }
                        }
                    }

                    self.refresh_tabs_for_dirs(&outcome.refresh_dirs);
                    self.show_operation_outcome(&outcome);
                }
                FsMessage::Notice { text, is_error } => {
                    self.notice = Some(Notice { text, is_error });
                }
            }
        }
    }

    fn poll_integration_messages(&mut self) {
        while let Ok(message) = self.integration_rx.try_recv() {
            match message {
                IntegrationMessage::Detected { detected } => {
                    self.detecting_integrations = false;
                    let overwrite = self.detecting_integrations_manual;
                    if self.apply_detected_integrations(&detected, overwrite) {
                        self.config.save_async();
                    }
                    self.refresh_available_integrations();
                }
                IntegrationMessage::Notice { text, is_error } => {
                    self.set_notice(text, is_error);
                }
                IntegrationMessage::DefenderFinished { path, result } => {
                    self.defender_scanning = false;
                    self.defender_result = Some(DefenderResultState { path, result });
                }
            }
        }
    }

    fn start_integration_detection(&mut self, manual: bool) {
        if self.detecting_integrations {
            return;
        }
        self.detecting_integrations = true;
        self.detecting_integrations_manual = manual;
        integrations::spawn_detect_integrations(self.ctx.clone(), self.integration_tx.clone());
    }

    fn apply_detected_integrations(
        &mut self,
        detected: &DetectedIntegrations,
        overwrite: bool,
    ) -> bool {
        let mut changed = false;
        let mut merge = |entry: &mut IntegrationEntry, found: &Option<PathBuf>| {
            let Some(path) = found else {
                return;
            };
            if !overwrite && !entry.path.as_os_str().is_empty() {
                return;
            }
            if entry.path != *path || !entry.enabled {
                entry.path = path.clone();
                entry.enabled = true;
                changed = true;
            }
        };

        merge(&mut self.config.integrations.seven_zip, &detected.seven_zip);
        merge(
            &mut self.config.integrations.notepad_plus_plus,
            &detected.notepad_plus_plus,
        );
        merge(&mut self.config.integrations.vlc, &detected.vlc);
        merge(
            &mut self.config.integrations.windows_defender,
            &detected.windows_defender,
        );
        merge(&mut self.config.integrations.vscode, &detected.vscode);

        changed
    }

    fn refresh_available_integrations(&mut self) {
        self.available_integrations = AvailableIntegrations::from_config(&self.config.integrations);
    }

    fn run_integration_action(&mut self, action: IntegrationAction) {
        if matches!(action, IntegrationAction::DefenderScan { .. }) {
            if self.defender_scanning {
                self.set_notice("Ya hay un análisis de Windows Defender en curso.", false);
                return;
            }
            self.defender_scanning = true;
            self.defender_result = None;
        }

        integrations::spawn_action(self.ctx.clone(), self.integration_tx.clone(), action);
    }

    fn show_defender_result(&mut self) {
        if self.defender_scanning
            || self.settings_open
            || self.properties.is_some()
            || self.dialog.is_some()
        {
            return;
        }
        let Some(state) = &self.defender_result else {
            return;
        };

        let mut close = false;
        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_defender_result")).show(&self.ctx, |ui| {
                ui.set_width(580.0);
                ui.heading("Windows Defender");
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(state.path.display().to_string())
                            .monospace()
                            .size(10.5)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(state.path.display().to_string());
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);

                match &state.result {
                    Ok(output) => {
                        ui.label(
                            RichText::new("Análisis completado sin errores.")
                                .strong()
                                .color(ui.visuals().hyperlink_color),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("hexplorer_defender_output")
                            .max_height(260.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(output).monospace().size(11.0))
                                        .wrap(),
                                );
                            });
                    }
                    Err(error) => {
                        ui.label(
                            RichText::new("El análisis no terminó correctamente.")
                                .strong()
                                .color(ui.visuals().error_fg_color),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("hexplorer_defender_error")
                            .max_height(260.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(error)
                                            .monospace()
                                            .size(11.0)
                                            .color(ui.visuals().error_fg_color),
                                    )
                                    .wrap(),
                                );
                            });
                    }
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                if ui.button("Cerrar").clicked() {
                    close = true;
                }
            });

        if modal.should_close() {
            close = true;
        }
        if close {
            self.defender_result = None;
        }
    }

    fn set_notice(&mut self, text: impl Into<String>, is_error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            is_error,
        });
    }

    fn set_error(&mut self, text: impl Into<String>) {
        self.set_notice(text, true);
    }

    fn show_operation_outcome(&mut self, outcome: &OperationOutcome) {
        if let Some(error) = &outcome.error {
            self.set_error(error.clone());
            return;
        }

        let mut text = outcome.summary.clone();
        if !outcome.errors.is_empty() {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            text.push_str(&format!(
                "{} error(es). {}",
                outcome.errors.len(),
                outcome.errors[0]
            ));
            self.set_error(text);
        } else if !text.is_empty() {
            self.set_notice(text, false);
        }
    }

    fn begin_operation(
        &mut self,
        title: impl Into<String>,
        clear_clipboard_on_success: bool,
        prune_clipboard_paths: Vec<PathBuf>,
    ) -> Option<u64> {
        if self.active_operation.is_some() {
            self.set_error("Hay una operación en curso. Espera a que termine.");
            return None;
        }

        let op_id = self.next_operation_id;
        self.next_operation_id = self.next_operation_id.wrapping_add(1);
        self.notice = None;
        self.active_operation = Some(OperationState {
            id: op_id,
            title: title.into(),
            done: 0,
            total: 0,
            clear_clipboard_on_success,
            prune_clipboard_paths,
        });
        Some(op_id)
    }

    fn refresh_tabs_for_dirs(&mut self, dirs: &[PathBuf]) {
        if dirs.is_empty() {
            return;
        }

        let mut reloads = Vec::new();
        let mut restart_searches = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            if tab.search.active {
                if dirs
                    .iter()
                    .any(|directory| path_is_within(directory, &tab.current_dir))
                {
                    restart_searches.push(index);
                }
            } else if dirs
                .iter()
                .any(|directory| same_path(directory, &tab.current_dir))
            {
                reloads.push((index, tab.current_dir.clone()));
            }
        }

        for (index, path) in reloads {
            self.load_tab(index, path, false);
        }
        for index in restart_searches {
            self.restart_search_for_tab(index);
        }
    }

    fn sync_search(&mut self) {
        let index = self.active_tab;
        if !self.tabs[index].search.active {
            return;
        }

        let query = self.tabs[index].filter.trim().to_owned();
        if query.is_empty() {
            let tab = &mut self.tabs[index];
            let needs_reset = !tab.search.started_query.is_empty()
                || tab.search.loading
                || !tab.search.results.is_empty()
                || tab.search.request_id.is_some()
                || tab.search.error.is_some();

            if needs_reset {
                tab.cancel_search();
                tab.search = SearchState {
                    active: true,
                    ..SearchState::default()
                };
                tab.order.clear();
                tab.visible.clear();
                tab.selected.clear();
                tab.anchor = None;
                tab.scroll_to_top = true;
            }
            return;
        }

        if self.tabs[index].search.started_query == query {
            return;
        }

        self.start_search_for_tab(index, query);
    }

    fn start_search_for_tab(&mut self, index: usize, query: String) {
        if index >= self.tabs.len() {
            return;
        }
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }

        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let tab = &mut self.tabs[index];
        let tab_id = tab.id;
        let root = tab.current_dir.clone();

        tab.cancel_search();
        tab.search = SearchState {
            active: true,
            loading: true,
            started_query: query.clone(),
            request_id: Some(request_id),
            cancel: Some(cancel.clone()),
            ..SearchState::default()
        };
        tab.filter_lower.clear();
        tab.order.clear();
        tab.visible.clear();
        tab.selected.clear();
        tab.anchor = None;
        tab.scroll_to_selected = false;
        tab.scroll_to_top = true;

        search::spawn_search(
            self.ctx.clone(),
            self.search_tx.clone(),
            SearchTask {
                tab_id,
                request_id,
                root,
                query,
                visibility: self.visibility_options(),
                cancel,
            },
        );
    }

    fn restart_search_for_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || !self.tabs[index].search.active {
            return;
        }

        let query = self.tabs[index].filter.trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.start_search_for_tab(index, query);
    }

    fn poll_search_messages(&mut self) {
        while let Ok(message) = self.search_rx.try_recv() {
            match message {
                SearchMessage::Progress {
                    tab_id,
                    request_id,
                    found,
                } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
                        && tab.search.request_id == Some(request_id)
                    {
                        tab.search.found = found;
                    }
                }
                SearchMessage::Finished {
                    tab_id,
                    request_id,
                    result,
                } => {
                    let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                        continue;
                    };
                    if tab.search.request_id != Some(request_id) {
                        continue;
                    }

                    tab.search.loading = false;
                    tab.search.cancel = None;
                    tab.selected.clear();
                    tab.anchor = None;

                    match result {
                        Ok(outcome) => {
                            tab.search.results = outcome.entries;
                            tab.search.truncated = outcome.truncated;
                            tab.search.errors = outcome.errors;
                            tab.search.found = tab.search.results.len();
                            tab.search.error = None;
                        }
                        Err(error) => {
                            tab.search.results.clear();
                            tab.search.found = 0;
                            tab.search.truncated = false;
                            tab.search.error = Some(error);
                        }
                    }

                    tab.rebuild_order();
                    tab.rebuild_visible();
                    tab.scroll_to_top = true;
                }
            }
        }
    }

    fn sync_preview(&mut self) {
        if !self.preview.visible {
            return;
        }

        match self.active().single_selection_path() {
            Some(path) => {
                if self.preview.requested_path.as_deref() != Some(path.as_path()) {
                    self.start_preview(path);
                }
            }
            None => {
                if self.preview.requested_path.is_some()
                    || self.preview.loading
                    || self.preview.data.is_some()
                    || self.preview.error.is_some()
                {
                    self.clear_preview();
                }
            }
        }
    }

    fn start_preview(&mut self, path: PathBuf) {
        let request_id = self.next_preview_request_id;
        self.next_preview_request_id = self.next_preview_request_id.wrapping_add(1);

        self.preview.request_id = request_id;
        self.preview.requested_path = Some(path.clone());
        self.preview.loading = true;
        self.preview.data = None;
        self.preview.texture = None;
        self.preview.error = None;

        preview::spawn_preview(self.ctx.clone(), self.preview_tx.clone(), request_id, path);
    }

    fn clear_preview(&mut self) {
        self.preview.request_id = 0;
        self.preview.requested_path = None;
        self.preview.loading = false;
        self.preview.data = None;
        self.preview.texture = None;
        self.preview.error = None;
    }

    fn poll_preview_messages(&mut self) {
        while let Ok(PreviewMessage::Loaded {
            request_id,
            path,
            result,
        }) = self.preview_rx.try_recv()
        {
            if request_id != self.preview.request_id
                || self.preview.requested_path.as_deref() != Some(path.as_path())
            {
                continue;
            }

            self.preview.loading = false;
            match result {
                Ok(mut data) => {
                    let texture = if let PreviewContent::Image(image) = &mut data.content {
                        let rgba = std::mem::take(&mut image.rgba);
                        let color_image = egui::ColorImage::from_rgba_unmultiplied(
                            [image.width as usize, image.height as usize],
                            &rgba,
                        );
                        Some(self.ctx.load_texture(
                            format!("hexplorer_preview_{request_id}"),
                            color_image,
                            egui::TextureOptions::LINEAR,
                        ))
                    } else {
                        None
                    };

                    self.preview.data = Some(data);
                    self.preview.texture = texture;
                    self.preview.error = None;
                }
                Err(error) => {
                    self.preview.data = None;
                    self.preview.texture = None;
                    self.preview.error = Some(error);
                }
            }
        }
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.active().selected_paths()
    }

    fn set_file_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if paths.is_empty() {
            return;
        }
        if self.active_operation.is_some() {
            self.set_error("Espera a que termine la operación en curso.");
            return;
        }

        self.file_clipboard = Some(FileClipboard {
            mode: if cut {
                ClipboardMode::Cut
            } else {
                ClipboardMode::Copy
            },
            paths: paths.clone(),
        });

        fs_ops::spawn_copy_text(self.ctx.clone(), self.fs_tx.clone(), paths_as_text(&paths));

        let text = if cut {
            format!(
                "{} en el portapapeles para mover. Pega con Ctrl+V.",
                count_elements(paths.len())
            )
        } else {
            format!(
                "{} en el portapapeles. Pega con Ctrl+V.",
                count_elements(paths.len())
            )
        };
        self.set_notice(text, false);
    }

    fn copy_selection(&mut self, cut: bool) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        self.set_file_clipboard(paths, cut);
    }

    fn paste_clipboard(&mut self) {
        let target_dir = self.active().current_dir.clone();
        self.paste_into(target_dir);
    }

    fn paste_into(&mut self, target_dir: PathBuf) {
        let Some(clipboard) = self.file_clipboard.clone() else {
            self.set_error("El portapapeles de archivos está vacío.");
            return;
        };
        if clipboard.paths.is_empty() {
            self.file_clipboard = None;
            self.set_error("El portapapeles de archivos está vacío.");
            return;
        }

        let mode = match clipboard.mode {
            ClipboardMode::Copy => TransferMode::Copy,
            ClipboardMode::Cut => TransferMode::Move,
        };
        let moving = matches!(clipboard.mode, ClipboardMode::Cut);
        let verb = if moving { "Moviendo" } else { "Copiando" };
        let title = format!("{verb} {}…", count_elements(clipboard.paths.len()));

        let Some(op_id) = self.begin_operation(
            title,
            matches!(clipboard.mode, ClipboardMode::Cut),
            Vec::new(),
        ) else {
            return;
        };

        fs_ops::spawn_copy_move(
            self.ctx.clone(),
            self.fs_tx.clone(),
            op_id,
            clipboard.paths,
            target_dir,
            mode,
        );
    }

    fn copy_paths_text(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }

        let text = paths_as_text(&paths);
        fs_ops::spawn_copy_text(self.ctx.clone(), self.fs_tx.clone(), text);

        let message = if paths.len() == 1 {
            "Ruta copiada al portapapeles.".to_owned()
        } else {
            format!("{} copiadas al portapapeles.", count_paths(paths.len()))
        };
        self.set_notice(message, false);
    }

    fn delete_paths(&mut self, paths: Vec<PathBuf>, permanent: bool) {
        if paths.is_empty() {
            return;
        }

        if self.active_operation.is_some() {
            self.set_error("Hay una operación en curso. Espera a que termine.");
            return;
        }

        if permanent {
            self.dialog = Some(Dialog::ConfirmDelete { paths });
            return;
        }

        let Some(op_id) = self.begin_operation("Enviando a la papelera…", false, paths.clone())
        else {
            return;
        };

        fs_ops::spawn_trash(self.ctx.clone(), self.fs_tx.clone(), op_id, paths);
    }

    fn delete_selection(&mut self, permanent: bool) {
        let paths = self.selected_paths();
        self.delete_paths(paths, permanent);
    }

    fn execute_permanent_delete(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }

        let Some(op_id) = self.begin_operation("Eliminando permanentemente…", false, paths.clone())
        else {
            return;
        };

        fs_ops::spawn_delete_permanent(self.ctx.clone(), self.fs_tx.clone(), op_id, paths);
    }

    fn open_rename_dialog(&mut self, path: PathBuf) {
        if self.active_operation.is_some() {
            self.set_error("Hay una operación en curso. Espera a que termine.");
            return;
        }

        let Some(file_name) = path.file_name() else {
            return;
        };
        let input = file_name.to_string_lossy().into_owned();

        self.dialog = Some(Dialog::Rename {
            path,
            input,
            error: None,
            focus: true,
        });
    }

    fn rename_selected(&mut self) {
        let paths = self.selected_paths();
        match paths.as_slice() {
            [] => {}
            [path] => self.open_rename_dialog(path.clone()),
            _ => self.set_error("Selecciona un único elemento para renombrar."),
        }
    }

    fn execute_rename(&mut self, path: PathBuf, new_name: String) {
        let Some(op_id) = self.begin_operation("Renombrando…", false, Vec::new()) else {
            return;
        };

        fs_ops::spawn_rename(self.ctx.clone(), self.fs_tx.clone(), op_id, path, new_name);
    }

    fn open_new_folder_dialog(&mut self, parent: PathBuf) {
        if self.active_operation.is_some() {
            self.set_error("Hay una operación en curso. Espera a que termine.");
            return;
        }

        self.dialog = Some(Dialog::NewFolder {
            parent,
            input: "Nueva carpeta".to_owned(),
            error: None,
            focus: true,
        });
    }

    fn execute_create_folder(&mut self, parent: PathBuf, name: String) {
        let Some(op_id) = self.begin_operation("Creando carpeta…", false, Vec::new()) else {
            return;
        };

        fs_ops::spawn_create_folder(self.ctx.clone(), self.fs_tx.clone(), op_id, parent, name);
    }

    fn pinned_path_keys(&self) -> HashSet<String> {
        self.config
            .favorites
            .iter()
            .map(|path| pinned_key(path))
            .collect()
    }

    fn toggle_pin(&mut self, path: PathBuf) {
        let already_pinned = self
            .config
            .favorites
            .iter()
            .any(|pinned| same_path(pinned, &path));

        if already_pinned {
            self.config
                .favorites
                .retain(|pinned| !same_path(pinned, &path));
        } else {
            self.config.favorites.push(path.clone());
        }

        self.favorites = favorites_from_config(&self.config);
        self.config.save_async();

        let message = if already_pinned {
            format!(
                "«{}» eliminado de accesos rápidos.",
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string())
            )
        } else {
            format!(
                "«{}» fijado en accesos rápidos.",
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string())
            )
        };
        self.set_notice(message, false);
    }

    fn apply_context_action(&mut self, action: ContextAction, tab_index: usize) {
        match action {
            ContextAction::Open { path, is_dir } => self.open_entry_in_tab(tab_index, path, is_dir),
            ContextAction::Copy(paths) => self.set_file_clipboard(paths, false),
            ContextAction::Cut(paths) => self.set_file_clipboard(paths, true),
            ContextAction::Paste { target_dir } => self.paste_into(target_dir),
            ContextAction::Rename { path } => self.open_rename_dialog(path),
            ContextAction::CopyPath(paths) => self.copy_paths_text(paths),
            ContextAction::Integration(action) => self.run_integration_action(action),
            ContextAction::Delete { paths, permanent } => self.delete_paths(paths, permanent),
            ContextAction::NewFolder { parent } => self.open_new_folder_dialog(parent),
            ContextAction::TogglePin(path) => self.toggle_pin(path),
            ContextAction::Properties(path) => self.open_properties(path),
            ContextAction::Refresh => self.reload_tab(tab_index),
        }
    }

    fn open_entry_in_tab(&mut self, tab_index: usize, path: PathBuf, is_dir: bool) {
        if is_dir {
            self.navigate_tab(tab_index, path);
        } else {
            self.notice = None;
            fs_ops::spawn_open_path(self.ctx.clone(), self.fs_tx.clone(), path);
        }
    }

    fn handle_tab_action_for(&mut self, tab_index: usize, action: TabAction) {
        match action {
            TabAction::Open { path, is_dir } => self.open_entry_in_tab(tab_index, path, is_dir),
            TabAction::Retry => self.reload_tab(tab_index),
            TabAction::Context(action) => self.apply_context_action(action, tab_index),
            TabAction::SetColumns(columns) => {
                if self.config.columns.size != columns.size
                    || self.config.columns.modified != columns.modified
                    || self.config.columns.created != columns.created
                    || self.config.columns.kind != columns.kind
                {
                    self.config.columns = columns;
                    self.config.save_async();
                }
            }
        }
    }

    fn handle_shortcuts(&mut self) {
        let clipboard_shortcut = self
            .ctx
            .input(|input| clipboard_shortcut_from_events(&input.events, input.modifiers.shift));

        if self.dialog.is_some() || self.settings_open || self.properties.is_some() {
            return;
        }

        let ctx = self.ctx.clone();

        let previous_tab = ctx
            .input_mut(|input| input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Tab));
        let next_tab = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Tab));
        let new_tab = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::T));
        let close_tab = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::W));

        if previous_tab {
            self.cycle_tab(false);
        }
        if next_tab {
            self.cycle_tab(true);
        }
        if new_tab {
            self.new_tab();
        }
        if close_tab {
            let index = self.active_tab;
            self.close_tab(index);
        }

        if self.tabs.is_empty() {
            return;
        }

        let mouse_back =
            ctx.input(|input| input.pointer.button_pressed(egui::PointerButton::Extra1));
        let mouse_forward =
            ctx.input(|input| input.pointer.button_pressed(egui::PointerButton::Extra2));
        if mouse_back || mouse_forward {
            egui::Popup::close_all(&ctx);
        }
        if mouse_back {
            self.go_back();
        } else if mouse_forward {
            self.go_forward();
        }

        let focus_path = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::L))
            || ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::D));
        if focus_path {
            self.active_mut().focus_path_input = true;
        }

        let toggle_search = ctx
            .input_mut(|input| input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::F));
        let toggle_preview = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::P));
        let toggle_split = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F3));
        let switch_pane = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F6));

        if toggle_split {
            self.toggle_split();
        }
        if switch_pane && self.split_view {
            self.focus_pane(!self.focused_left);
        }
        if toggle_preview {
            self.toggle_preview();
        }
        if toggle_search {
            let index = self.active_tab;
            let active = !self.tabs[index].search.active;
            self.tabs[index].set_search_active(active);
            self.sync_search();
        }

        let text_focus = ctx.text_edit_focused();
        let popup_open = egui::Popup::is_any_open(&ctx);

        if !text_focus && !popup_open {
            let back = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowLeft));
            let forward = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowRight));
            let up = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowUp));
            let reload = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F5));
            let up_level =
                ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Backspace));
            let move_up = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
            let move_down =
                ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
            let first = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Home));
            let last = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::End));
            let select_all = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::A));
            let properties = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::Enter));
            let open = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));

            let permanent_delete =
                ctx.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::Delete));
            let delete = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Delete));
            let rename = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F2));
            let new_folder = ctx.input_mut(|input| {
                input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::N)
            });

            if back {
                self.go_back();
            }
            if forward {
                self.go_forward();
            }
            if up || up_level {
                self.go_up();
            }
            if reload {
                self.reload_active();
            }

            let active_tab = self.active_tab;
            if move_up {
                self.tabs[active_tab].move_selection(-1);
            }
            if move_down {
                self.tabs[active_tab].move_selection(1);
            }
            if first {
                self.tabs[active_tab].select_edge(false);
            }
            if last {
                self.tabs[active_tab].select_edge(true);
            }
            if select_all {
                self.tabs[active_tab].select_all_visible();
            }
            if open
                && let Some((path, is_dir)) = self.tabs[active_tab]
                    .selected_entry()
                    .map(|entry| (entry.path.clone(), entry.is_dir))
            {
                self.open_entry(path, is_dir);
            }

            if rename {
                self.rename_selected();
            }
            if permanent_delete {
                self.delete_selection(true);
            } else if delete {
                self.delete_selection(false);
            }
            if new_folder {
                let parent = self.active().current_dir.clone();
                self.open_new_folder_dialog(parent);
            }
            if properties {
                let path = self.tabs[active_tab]
                    .selected_entry()
                    .map(|entry| entry.path.clone())
                    .unwrap_or_else(|| self.tabs[active_tab].current_dir.clone());
                self.open_properties(path);
            }

            match clipboard_shortcut {
                Some(ClipboardShortcut::Copy) => self.copy_selection(false),
                Some(ClipboardShortcut::Cut) => self.copy_selection(true),
                Some(ClipboardShortcut::Paste) => self.paste_clipboard(),
                Some(ClipboardShortcut::ShiftDelete) => self.delete_selection(true),
                None => {}
            }
        }
    }

    fn apply_toolbar_action(&mut self, action: ToolbarAction) {
        match action {
            ToolbarAction::Back => self.go_back(),
            ToolbarAction::Forward => self.go_forward(),
            ToolbarAction::Up => self.go_up(),
            ToolbarAction::Reload => self.reload_active(),
            ToolbarAction::Navigate(path) => self.navigate_active(path),
            ToolbarAction::OpenSettings => self.open_settings(),
            ToolbarAction::ToggleSearch => {
                let index = self.active_tab;
                let active = !self.tabs[index].search.active;
                self.tabs[index].set_search_active(active);
                self.sync_search();
            }
            ToolbarAction::TogglePreview => self.toggle_preview(),
        }
    }

    fn toggle_preview(&mut self) {
        self.preview.visible = !self.preview.visible;
        if self.preview.visible {
            self.sync_preview();
        }
    }

    fn open_settings(&mut self) {
        self.settings_open = true;
    }

    fn show_top_bar(&mut self, ui: &mut egui::Ui) {
        let mut activate_tab: Option<usize> = None;
        let mut close_tab: Option<usize> = None;
        let mut create_tab = false;
        let mut toolbar_action: Option<ToolbarAction> = None;
        let mut view_mode = self.config.view_mode;
        let dark_mode = self.dark_mode;
        let chrome = chrome_bg(dark_mode);
        let preview_visible = self.preview.visible;

        egui::Panel::top("hexplorer_top")
            .frame(
                egui::Frame::NONE
                    .fill(chrome)
                    .inner_margin(Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("hexplorer_tabs")
                    .max_height(34.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (index, tab) in self.tabs.iter().enumerate() {
                                let is_active = index == self.active_tab;
                                let is_secondary = self.split_view && index == self.secondary_tab;
                                let title = tab.title();
                                let tooltip = if is_active {
                                    format!("{} · panel activo", tab.current_dir.display())
                                } else if is_secondary {
                                    format!("{} · panel secundario", tab.current_dir.display())
                                } else {
                                    tab.current_dir.display().to_string()
                                };

                                let (response, close_response) =
                                    tab_chip(ui, &title, is_active, is_secondary, &tooltip);

                                if response.clicked() {
                                    activate_tab = Some(index);
                                }
                                if response.middle_clicked() {
                                    close_tab = Some(index);
                                }
                                if close_response.clicked() {
                                    close_tab = Some(index);
                                }

                                if index + 1 < self.tabs.len() {
                                    ui.add_space(2.0);
                                }
                            }

                            let new_response = ui
                                .add(
                                    egui::Button::new("+")
                                        .frame(false)
                                        .min_size(Vec2::new(24.0, 24.0)),
                                )
                                .on_hover_text("Nueva pestaña (Ctrl+T)");
                            if new_response.clicked() {
                                create_tab = true;
                            }
                        });
                    });

                ui.add_space(2.0);

                ui.horizontal(|ui| {
                    let tab = &mut self.tabs[self.active_tab];

                    let can_back = tab.history_index > 0;
                    let can_forward = tab.history_index + 1 < tab.history.len();
                    let can_up = tab.current_dir.parent().is_some();

                    if icon_button(
                        ui,
                        ToolbarIcon::Back,
                        "Atrás (Alt+Izquierda)",
                        "Atrás",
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
                        "Adelante (Alt+Derecha)",
                        "Adelante",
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
                        "Subir un nivel (Alt+Arriba)",
                        "Subir",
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
                        "Recargar (F5)",
                        "Recargar",
                        true,
                        false,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::Reload);
                    }

                    let reserved = FILTER_WIDTH + 270.0;
                    let path_width = (ui.available_width() - reserved).max(120.0);
                    let path_response = ui.add_sized(
                        Vec2::new(path_width, 24.0),
                        egui::TextEdit::singleline(&mut tab.path_input)
                            .font(TextStyle::Monospace)
                            .hint_text("Ruta")
                            .background_color(text_edit_bg(dark_mode)),
                    );
                    if tab.focus_path_input {
                        path_response.request_focus();
                        tab.focus_path_input = false;
                    }

                    let enter_pressed = ui.input(|input| input.key_pressed(Key::Enter));
                    if path_response.lost_focus() && enter_pressed {
                        if let Some(path) = resolve_input_path(&tab.path_input, &tab.current_dir) {
                            toolbar_action = Some(ToolbarAction::Navigate(path));
                        }
                    } else if path_response.lost_focus() {
                        tab.path_input = tab.current_dir.display().to_string();
                    } else if path_response.has_focus()
                        && ui.input(|input| input.key_pressed(Key::Escape))
                    {
                        tab.path_input = tab.current_dir.display().to_string();
                        path_response.surrender_focus();
                    }

                    let search_active = tab.search.active;
                    if icon_button(
                        ui,
                        ToolbarIcon::Recursive,
                        "Buscar también en todas las subcarpetas (Ctrl+Shift+F)",
                        "Recursivo",
                        true,
                        search_active,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::ToggleSearch);
                    }

                    if icon_button(
                        ui,
                        ToolbarIcon::Preview,
                        "Mostrar u ocultar la vista previa (Alt+P)",
                        "Vista previa",
                        true,
                        preview_visible,
                    )
                    .clicked()
                    {
                        toolbar_action = Some(ToolbarAction::TogglePreview);
                    }

                    let view_response = icon_button(
                        ui,
                        ToolbarIcon::ViewMode,
                        &format!("Modo de vista: {}", view_mode.label()),
                        "Modo de vista",
                        true,
                        false,
                    );
                    egui::Popup::menu(&view_response).show(|ui| {
                        for mode in ViewMode::ALL {
                            if ui
                                .selectable_label(view_mode == mode, mode.label())
                                .clicked()
                            {
                                view_mode = mode;
                                ui.close();
                            }
                        }
                    });

                    if settings_button(ui).on_hover_text("Ajustes").clicked() {
                        toolbar_action = Some(ToolbarAction::OpenSettings);
                    }

                    let filter_response = ui.add_sized(
                        Vec2::new(FILTER_WIDTH, 24.0),
                        egui::TextEdit::singleline(&mut tab.filter)
                            .id_salt(("hexplorer_filter", tab.id))
                            .hint_text(if search_active {
                                "Buscar (* y ?) en subcarpetas…"
                            } else {
                                "Filtrar (* y ?) en esta carpeta…"
                            })
                            .background_color(text_edit_bg(dark_mode)),
                    );
                    if filter_response.changed() {
                        tab.apply_filter();
                    }
                    let escape_pressed = ui.input(|input| input.key_pressed(Key::Escape));
                    if (filter_response.has_focus() || filter_response.lost_focus())
                        && escape_pressed
                    {
                        tab.filter.clear();
                        tab.apply_filter();
                        filter_response.surrender_focus();
                    }
                });
            });

        if let Some(index) = close_tab {
            self.close_tab(index);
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

    fn show_status_bar(&mut self, ui: &mut egui::Ui) {
        let mut dismiss_notice = false;
        let dark_mode = self.dark_mode;
        let chrome = chrome_bg(dark_mode);

        egui::Panel::bottom("hexplorer_status")
            .frame(
                egui::Frame::NONE
                    .fill(chrome)
                    .inner_margin(Margin::symmetric(10, 3)),
            )
            .show(ui, |ui| {
                let tab = &self.tabs[self.active_tab];

                ui.horizontal(|ui| {
                    if self.defender_scanning {
                        ui.spinner();
                        ui.label(RichText::new("Analizando con Windows Defender…").weak());
                        ui.separator();
                    }
                    if let Some(operation) = &self.active_operation {
                        ui.spinner();
                        ui.label(RichText::new(&operation.title).strong());
                        if operation.total > 0 {
                            let fraction = operation.done as f32 / operation.total as f32;
                            ui.add(egui::ProgressBar::new(fraction).desired_width(170.0).text(
                                format!(
                                    "{} / {}",
                                    operation.done.min(operation.total),
                                    operation.total
                                ),
                            ));
                        } else {
                            ui.label(RichText::new("Preparando…").weak());
                        }
                    } else if tab.loading {
                        ui.spinner();
                        ui.label(RichText::new("Leyendo carpeta…").weak());
                    } else if tab.error.is_some() {
                        let color = ui.visuals().error_fg_color;
                        ui.label(
                            RichText::new("No se pudo cargar la carpeta")
                                .color(color)
                                .strong(),
                        );
                    } else if tab.search.active {
                        if tab.filter.trim().is_empty() {
                            ui.label(
                                RichText::new(
                                    "Búsqueda recursiva activa. Escribe un término para buscar.",
                                )
                                .weak(),
                            );
                        } else if tab.search.loading {
                            ui.spinner();
                            ui.label(
                                RichText::new(format!(
                                    "Buscando en subcarpetas… {} encontrados",
                                    tab.search.found
                                ))
                                .weak(),
                            );
                        } else if tab.search.error.is_some() {
                            let color = ui.visuals().error_fg_color;
                            ui.label(RichText::new("Error en la búsqueda").color(color).strong());
                        } else {
                            let total = tab.search.results.len();
                            let mut text = if total == 1 {
                                "1 resultado en subcarpetas".to_owned()
                            } else {
                                format!("{total} resultados en subcarpetas")
                            };
                            if tab.search.truncated {
                                text.push_str(&format!(
                                    " · límite de {} resultados",
                                    search::result_limit()
                                ));
                            }
                            if tab.search.errors > 0 {
                                text.push_str(&format!(
                                    " · {} carpeta(s) sin acceso",
                                    tab.search.errors
                                ));
                            }
                            if !tab.selected.is_empty() {
                                text.push_str(" · ");
                                text.push_str(&count_selected(tab.selected.len()));
                            }
                            ui.label(text);
                        }
                    } else {
                        let total = tab.entries.len();
                        let shown = tab.visible.len();
                        let mut text = if tab.filter.is_empty() {
                            count_elements(total)
                        } else {
                            format!("{} de {}", count_elements(shown), count_elements(total))
                        };

                        if !tab.selected.is_empty() {
                            text.push_str(" · ");
                            text.push_str(&count_selected(tab.selected.len()));
                        }
                        ui.label(text);
                    }

                    if self.split_view {
                        ui.separator();
                        ui.label(
                            RichText::new(if self.focused_left {
                                "Panel izquierdo"
                            } else {
                                "Panel derecho"
                            })
                            .weak()
                            .size(11.0),
                        )
                        .on_hover_text("F6 cambia el panel activo");
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(notice) = &self.notice {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("x").size(10.0))
                                        .frame(false)
                                        .small()
                                        .min_size(Vec2::new(18.0, 18.0)),
                                )
                                .on_hover_text("Descartar aviso")
                                .clicked()
                            {
                                dismiss_notice = true;
                            }

                            let color = if notice.is_error {
                                ui.visuals().error_fg_color
                            } else {
                                ui.visuals().weak_text_color()
                            };
                            let width = ui.available_width();
                            ui.add_sized(
                                Vec2::new(width, 18.0),
                                egui::Label::new(RichText::new(&notice.text).color(color))
                                    .truncate(),
                            )
                            .on_hover_text(&notice.text);
                        } else {
                            let width = ui.available_width();
                            ui.add_sized(
                                Vec2::new(width, 18.0),
                                egui::Label::new(
                                    RichText::new(tab.current_dir.display().to_string())
                                        .monospace()
                                        .weak(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(tab.current_dir.display().to_string());
                        }
                    });
                });
            });

        if dismiss_notice {
            self.notice = None;
        }
    }

    fn show_sidebar(&mut self, ui: &mut egui::Ui) {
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

    fn show_preview_panel(&mut self, ui: &mut egui::Ui) {
        if !self.preview.visible {
            return;
        }

        let mut close = false;
        let dark_mode = self.dark_mode;
        let chrome = chrome_bg(dark_mode);
        let selection_count = self.active().selected.len();

        egui::Panel::right("hexplorer_preview")
            .default_size(360.0)
            .min_size(250.0)
            .max_size(680.0)
            .resizable(true)
            .frame(
                egui::Frame::NONE
                    .fill(chrome)
                    .inner_margin(Margin::symmetric(10, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("VISTA PREVIA").size(11.0).weak());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("x").size(10.0))
                                    .frame(false)
                                    .small()
                                    .min_size(Vec2::new(18.0, 18.0)),
                            )
                            .on_hover_text("Cerrar vista previa (Alt+P)")
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(8.0);

                if self.preview.loading {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.add_space(6.0);
                        let name = self
                            .preview
                            .requested_path
                            .as_ref()
                            .and_then(|path| path.file_name())
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "Archivo".to_owned());
                        ui.label(RichText::new(format!("Cargando «{name}»…")).weak());
                    });
                } else if let Some(error) = &self.preview.error {
                    let error_color = ui.visuals().error_fg_color;
                    ui.label(
                        RichText::new("No se pudo cargar la vista previa")
                            .color(error_color)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(error).color(error_color)).wrap());
                } else if let Some(data) = &self.preview.data {
                    let name = data
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| data.path.display().to_string());
                    ui.label(RichText::new(name).size(15.0).strong());
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(data.path.display().to_string())
                                .monospace()
                                .size(10.5)
                                .weak(),
                        )
                        .truncate(),
                    )
                    .on_hover_text(data.path.display().to_string());
                    ui.add_space(8.0);

                    let size_text = if data.is_dir {
                        "Tamaño: — (carpeta)".to_owned()
                    } else {
                        format!(
                            "Tamaño: {} ({} bytes)",
                            format_size(data.size),
                            data.size
                        )
                    };
                    ui.label(RichText::new(size_text).weak());
                    ui.label(
                        RichText::new(format!(
                            "Modificado: {}",
                            format_modified(data.modified)
                        ))
                        .weak(),
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    match &data.content {
                        PreviewContent::Text { text, truncated } => {
                            if *truncated {
                                ui.label(
                                    RichText::new("Mostrando los primeros 64 KB.")
                                        .weak()
                                        .size(10.5),
                                );
                                ui.add_space(4.0);
                            }
                            egui::ScrollArea::both()
                                .id_salt("hexplorer_preview_text")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(text).monospace().size(12.0),
                                        )
                                        .selectable(false)
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                });
                        }
                        PreviewContent::Image(image) => {
                            if let Some(texture) = &self.preview.texture {
                                let texture_size = texture.resolution_vec2();
                                let available_width = ui.available_width();
                                let available_height =
                                    (ui.available_height() - 34.0).max(120.0);
                                let scale = (available_width / texture_size.x)
                                    .min(available_height / texture_size.y)
                                    .min(1.0);
                                let display_size = texture_size * scale;

                                ui.vertical_centered(|ui| {
                                    ui.add(
                                        egui::Image::new(texture)
                                            .fit_to_exact_size(display_size),
                                    );
                                });
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!(
                                        "{} × {} px",
                                        image.width, image.height
                                    ))
                                    .weak()
                                    .size(10.5),
                                );
                            } else {
                                ui.label(
                                    RichText::new("Preparando la imagen…").weak(),
                                );
                            }
                        }
                        PreviewContent::Metadata => {
                            if data.is_dir {
                                ui.label(
                                    RichText::new(
                                        "Carpeta: no hay una previsualización de contenido.",
                                    )
                                    .weak(),
                                );
                            } else {
                                ui.label(
                                    RichText::new(
                                        "Sin previsualización. Se muestran los metadatos del archivo.",
                                    )
                                    .weak(),
                                );
                            }
                        }
                    }
                } else if selection_count == 0 {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("Selecciona un archivo para previsualizarlo.")
                                .weak(),
                        );
                    });
                } else if selection_count == 1 {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Preparando la vista previa…").weak());
                    });
                } else {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} elementos seleccionados.",
                                selection_count
                            ))
                            .weak(),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Selecciona un único elemento para ver su vista previa.")
                                .weak(),
                        );
                    });
                }
            });

        if close {
            self.preview.visible = false;
        }
    }

    fn show_central(&mut self, ui: &mut egui::Ui) {
        let split_view = self.split_view;
        let focused_left = self.focused_left;
        let (left_tab, right_tab) = self.pane_tabs();
        let has_clipboard = self.file_clipboard.is_some();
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
        };
        let dark_mode = self.dark_mode;
        let content = content_bg(dark_mode);
        let mut left_action: Option<TabAction> = None;
        let mut right_action: Option<TabAction> = None;
        let mut left_rect = None;
        let mut right_rect = None;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(content)
                    .inner_margin(Margin::symmetric(6, 6)),
            )
            .show(ui, |ui| {
                if split_view {
                    let available = ui.available_width().max(320.0);
                    let max_left = (available - 180.0).max(240.0);
                    let left = egui::Panel::left("hexplorer_split_left")
                        .default_size((available * 0.5).max(200.0))
                        .min_size(160.0)
                        .max_size(max_left)
                        .resizable(true)
                        .frame(pane_frame(focused_left, dark_mode))
                        .show(ui, |ui| {
                            left_action =
                                self.show_pane(ui, left_tab, focused_left, true, &tab_options);
                        });
                    left_rect = Some(left.response.rect);

                    let right = egui::CentralPanel::default()
                        .frame(pane_frame(!focused_left, dark_mode))
                        .show(ui, |ui| {
                            right_action =
                                self.show_pane(ui, right_tab, !focused_left, true, &tab_options);
                        });
                    right_rect = Some(right.response.rect);
                } else {
                    left_action = self.show_pane(ui, self.active_tab, true, false, &tab_options);
                }
            });

        if split_view {
            let pointer_pos = self.ctx.input(|input| input.pointer.interact_pos());
            let clicked = self.ctx.input(|input| input.pointer.any_click());
            if clicked
                && self.dialog.is_none()
                && let Some(pos) = pointer_pos
            {
                if left_rect.is_some_and(|rect| rect.contains(pos)) {
                    self.focus_pane(true);
                } else if right_rect.is_some_and(|rect| rect.contains(pos)) {
                    self.focus_pane(false);
                }
            }

            if let Some(action) = left_action {
                self.focus_pane(true);
                self.handle_tab_action_for(left_tab, action);
            }
            if let Some(action) = right_action {
                self.focus_pane(false);
                self.handle_tab_action_for(right_tab, action);
            }
        } else if let Some(action) = left_action {
            self.handle_tab_action_for(self.active_tab, action);
        }
    }

    fn show_pane(
        &mut self,
        ui: &mut egui::Ui,
        tab_index: usize,
        focused: bool,
        show_header: bool,
        options: &TabUiOptions<'_>,
    ) -> Option<TabAction> {
        if tab_index >= self.tabs.len() {
            return None;
        }

        if show_header {
            let title = self.tabs[tab_index].title();
            let path = self.tabs[tab_index].current_dir.display().to_string();
            let accent = if focused {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().weak_text_color()
            };

            ui.horizontal(|ui| {
                ui.label(RichText::new(title).size(12.5).strong());
                if focused {
                    ui.label(RichText::new("ACTIVO").size(9.0).strong().color(accent));
                }
            });
            ui.add(egui::Label::new(RichText::new(&path).monospace().size(10.0).weak()).truncate())
                .on_hover_text(path);
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
        }

        let tab = &mut self.tabs[tab_index];
        tab.show(ui, options, &mut self.thumbnails)
    }

    fn show_dialog(&mut self) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };

        let mut submit: Option<DialogSubmit> = None;
        let mut cancel = false;
        let dark_mode = self.dark_mode;
        let edit_background = text_edit_bg(dark_mode);

        let modal = egui::Modal::new(egui::Id::unique("hexplorer_dialog")).show(
            &self.ctx,
            |ui| {
                ui.set_width(470.0);

                match &mut dialog {
                    Dialog::Rename {
                        path,
                        input,
                        error,
                        focus,
                    } => {
                        ui.heading("Renombrar");
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(path.display().to_string())
                                    .monospace()
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("hexplorer_rename_input")
                                .desired_width(f32::INFINITY)
                                .background_color(edit_background),
                        );
                        if *focus {
                            response.request_focus();
                            *focus = false;
                        }
                        if let Some(error) = error {
                            ui.add_space(4.0);
                            let color = ui.visuals().error_fg_color;
                            ui.label(RichText::new(error.as_str()).color(color));
                        }

                        let enter = ui.input(|input| input.key_pressed(Key::Enter));
                        let mut do_submit = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Renombrar").clicked() {
                                do_submit = true;
                            }
                            if ui.button("Cancelar").clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            match fs_ops::validate_entry_name(input) {
                                Ok(()) => {
                                    submit = Some(DialogSubmit::Rename {
                                        path: path.clone(),
                                        new_name: input.clone(),
                                    });
                                }
                                Err(message) => {
                                    *error = Some(message);
                                    response.request_focus();
                                }
                            }
                        }
                    }
                    Dialog::NewFolder {
                        parent,
                        input,
                        error,
                        focus,
                    } => {
                        ui.heading("Nueva carpeta");
                        ui.add_space(2.0);
                        ui.label(RichText::new("Se creará en:").weak());
                        ui.add(
                            egui::Label::new(
                                RichText::new(parent.display().to_string())
                                    .monospace()
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);

                        let response = ui.add(
                            egui::TextEdit::singleline(input)
                                .id_salt("hexplorer_new_folder_input")
                                .desired_width(f32::INFINITY)
                                .background_color(edit_background),
                        );
                        if *focus {
                            response.request_focus();
                            *focus = false;
                        }
                        if let Some(error) = error {
                            ui.add_space(4.0);
                            let color = ui.visuals().error_fg_color;
                            ui.label(RichText::new(error.as_str()).color(color));
                        }

                        let enter = ui.input(|input| input.key_pressed(Key::Enter));
                        let mut do_submit = false;
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Crear carpeta").clicked() {
                                do_submit = true;
                            }
                            if ui.button("Cancelar").clicked() {
                                cancel = true;
                            }
                        });

                        if enter || do_submit {
                            match fs_ops::validate_entry_name(input) {
                                Ok(()) => {
                                    submit = Some(DialogSubmit::NewFolder {
                                        parent: parent.clone(),
                                        name: input.clone(),
                                    });
                                }
                                Err(message) => {
                                    *error = Some(message);
                                    response.request_focus();
                                }
                            }
                        }
                    }
                    Dialog::ConfirmDelete { paths } => {
                        let error_color = ui.visuals().error_fg_color;
                        ui.heading("Eliminar permanentemente");
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Esta acción no se puede deshacer. Los elementos no se enviarán a la Papelera.",
                            )
                            .color(error_color),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new(count_elements(paths.len())).strong());
                        ui.add_space(4.0);

                        for path in paths.iter().take(6) {
                            let name = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            ui.add(egui::Label::new(RichText::new(format!("· {name}")).weak()).truncate());
                        }
                        if paths.len() > 6 {
                            ui.label(
                                RichText::new(format!("… y {} más", paths.len() - 6)).weak(),
                            );
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(egui::Button::new(
                                    RichText::new("Eliminar permanentemente")
                                        .color(error_color),
                                ))
                                .clicked()
                            {
                                submit = Some(DialogSubmit::ConfirmDelete {
                                    paths: paths.clone(),
                                });
                            }
                            if ui.button("Cancelar").clicked() {
                                cancel = true;
                            }
                        });
                    }
                }
            },
        );

        if modal.should_close() {
            cancel = true;
        }

        if let Some(submit) = submit {
            self.execute_dialog_submit(submit);
        } else if !cancel {
            self.dialog = Some(dialog);
        }
    }

    fn execute_dialog_submit(&mut self, submit: DialogSubmit) {
        match submit {
            DialogSubmit::Rename { path, new_name } => {
                self.execute_rename(path, new_name);
            }
            DialogSubmit::NewFolder { parent, name } => {
                self.execute_create_folder(parent, name);
            }
            DialogSubmit::ConfirmDelete { paths } => {
                self.execute_permanent_delete(paths);
            }
        }
    }

    fn show_settings(&mut self) {
        if !self.settings_open {
            return;
        }

        let mut close = false;
        let dark_mode = self.dark_mode;
        let mut theme = self.config.theme;
        let mut show_hidden = self.config.show_hidden;
        let mut show_system = self.config.show_system;
        let mut hide_known_extensions = self.config.hide_known_extensions;
        let mut view_mode = self.config.view_mode;
        let mut columns = self.config.columns;
        let mut integrations = self.config.integrations.clone();
        let mut seven_zip_path = integrations.seven_zip.path.display().to_string();
        let mut notepad_path = integrations.notepad_plus_plus.path.display().to_string();
        let mut vlc_path = integrations.vlc.path.display().to_string();
        let mut defender_path = integrations.windows_defender.path.display().to_string();
        let mut vscode_path = integrations.vscode.path.display().to_string();
        let mut detect_integrations = false;
        let mut import_pins = false;
        let current_dir = self.active().current_dir.clone();
        let pinned_before = self.config.favorites.clone();
        let mut pin_current = false;
        let mut remove_pin: Option<PathBuf> = None;
        let current_is_pinned = self
            .config
            .favorites
            .iter()
            .any(|path| same_path(path, &current_dir));

        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_settings")).show(&self.ctx, |ui| {
                ui.set_width(560.0);
                let scroll_height = (ui.ctx().content_rect().height() - 150.0).max(320.0);
                egui::ScrollArea::vertical()
                    .id_salt("hexplorer_settings_scroll")
                    .max_height(scroll_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                ui.heading("Ajustes");
                ui.add_space(8.0);

                ui.label(RichText::new("Tema").strong());
                ui.horizontal(|ui| {
                    ui.radio_value(&mut theme, ThemeMode::System, "Sistema");
                    ui.radio_value(&mut theme, ThemeMode::Light, "Claro");
                    ui.radio_value(&mut theme, ThemeMode::Dark, "Oscuro");
                });
                if theme == ThemeMode::System {
                    ui.label(
                        RichText::new(
                            "Usa el tema claro u oscuro configurado actualmente en Windows.",
                        )
                        .weak()
                        .size(10.5),
                    );
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Visibilidad en Windows").strong());
                ui.checkbox(&mut show_hidden, "Mostrar archivos ocultos");
                ui.checkbox(&mut show_system, "Mostrar archivos protegidos del sistema");
                ui.checkbox(&mut hide_known_extensions, "Ocultar extensiones conocidas");

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Vista y columnas").strong());
                ui.horizontal(|ui| {
                    ui.label("Modo de vista:");
                    egui::ComboBox::from_id_salt("hexplorer_settings_view_mode")
                        .width(150.0)
                        .selected_text(view_mode.label())
                        .show_ui(ui, |ui| {
                            for mode in ViewMode::ALL {
                                ui.selectable_value(&mut view_mode, mode, mode.label());
                            }
                        });
                });
                ui.label(
                    RichText::new("Columnas en modo Detalles")
                        .size(11.0)
                        .weak(),
                );
                ui.checkbox(&mut columns.size, "Tamaño");
                ui.checkbox(&mut columns.modified, "Fecha de modificación");
                ui.checkbox(&mut columns.created, "Fecha de creación");
                ui.checkbox(&mut columns.kind, "Tipo");

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Integraciones").strong());
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.detecting_integrations,
                            egui::Button::new("Detectar programas"),
                        )
                        .clicked()
                    {
                        detect_integrations = true;
                    }
                    if self.detecting_integrations {
                        ui.spinner();
                        ui.label(RichText::new("Buscando programas instalados…").weak());
                    }
                });
                ui.label(
                    RichText::new(
                        "Se buscan rutas estándar, Program Files, LocalAppData y PATH. \
                         Solo se muestran en el menú contextual las integraciones activas \
                         cuyo ejecutable existe.",
                    )
                    .weak()
                    .size(10.5),
                );

                integration_path_row(
                    ui,
                    "7-Zip",
                    "Ruta a 7zFM.exe o 7zG.exe. Se usa el otro ejecutable del mismo directorio.",
                    &mut integrations.seven_zip.enabled,
                    &mut seven_zip_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "Notepad++",
                    "Ruta a notepad++.exe.",
                    &mut integrations.notepad_plus_plus.enabled,
                    &mut notepad_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "VLC",
                    "Ruta a vlc.exe.",
                    &mut integrations.vlc.enabled,
                    &mut vlc_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "Windows Defender",
                    "Ruta a MpCmdRun.exe.",
                    &mut integrations.windows_defender.enabled,
                    &mut defender_path,
                    dark_mode,
                );
                integration_path_row(
                    ui,
                    "Visual Studio Code",
                    "Ruta a Code.exe o code.cmd.",
                    &mut integrations.vscode.enabled,
                    &mut vscode_path,
                    dark_mode,
                );
                ui.checkbox(
                    &mut integrations.terminal,
                    "Terminal de Windows (CMD y PowerShell)",
                );

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Accesos rápidos").strong());
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.importing_pins,
                            egui::Button::new(if self.importing_pins {
                                "Importando…"
                            } else {
                                "Importar de Windows"
                            }),
                        )
                        .on_hover_text(
                            "Lee una vez los accesos fijados en el Explorador de Windows",
                        )
                        .clicked()
                    {
                        import_pins = true;
                    }
                    if self.importing_pins {
                        ui.spinner();
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Carpetas fijadas").size(11.0).weak());
                if pinned_before.is_empty() {
                    ui.label(RichText::new("Todavía no hay carpetas fijadas.").weak());
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("hexplorer_settings_pins")
                        .max_height(150.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for path in &pinned_before {
                                ui.horizontal(|ui| {
                                    let label = path
                                        .file_name()
                                        .map(|name| name.to_string_lossy().into_owned())
                                        .filter(|name| !name.is_empty())
                                        .unwrap_or_else(|| path.display().to_string());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(label).monospace().size(10.5),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(path.display().to_string());
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            if ui.small_button("Quitar").clicked() {
                                                remove_pin = Some(path.clone());
                                            }
                                        },
                                    );
                                });
                            }
                        });
                }
                if ui
                    .add_enabled(
                        !current_is_pinned,
                        egui::Button::new("Fijar carpeta actual"),
                    )
                    .on_hover_text(current_dir.display().to_string())
                    .clicked()
                {
                    pin_current = true;
                }
                ui.label(
                    RichText::new(
                        "También puedes fijar o desfijar carpetas desde el menú contextual de la lista.",
                    )
                    .weak()
                    .size(10.5),
                );
                if let Some(notice) = &self.notice {
                    ui.add_space(4.0);
                    let color = if notice.is_error {
                        ui.visuals().error_fg_color
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.add(egui::Label::new(RichText::new(&notice.text).color(color)).wrap());
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                if ui.button("Cerrar").clicked() {
                    close = true;
                }
                    });
            });

        if modal.should_close() {
            close = true;
        }

        integrations.seven_zip.path = PathBuf::from(seven_zip_path.trim());
        integrations.notepad_plus_plus.path = PathBuf::from(notepad_path.trim());
        integrations.vlc.path = PathBuf::from(vlc_path.trim());
        integrations.windows_defender.path = PathBuf::from(defender_path.trim());
        integrations.vscode.path = PathBuf::from(vscode_path.trim());

        let mut changed = false;

        if theme != self.config.theme {
            self.config.theme = theme;
            if theme == ThemeMode::System {
                self.system_dark = detect_system_dark();
            }
            self.dark_mode = effective_dark(self.config.theme, self.system_dark);
            apply_theme(&self.ctx, self.dark_mode);
            changed = true;
        }

        if hide_known_extensions != self.config.hide_known_extensions {
            self.config.hide_known_extensions = hide_known_extensions;
            changed = true;
        }

        if view_mode != self.config.view_mode {
            self.config.view_mode = view_mode;
            changed = true;
        }

        if columns != self.config.columns {
            self.config.columns = columns;
            changed = true;
        }

        if integrations != self.config.integrations {
            self.config.integrations = integrations;
            self.refresh_available_integrations();
            changed = true;
        }

        if show_hidden != self.config.show_hidden || show_system != self.config.show_system {
            self.config.show_hidden = show_hidden;
            self.config.show_system = show_system;
            changed = true;
            self.reload_all_tabs_for_visibility();
        }

        if changed {
            self.config.save_async();
        }

        if import_pins {
            self.import_windows_pins();
        }

        if detect_integrations {
            self.start_integration_detection(true);
        }

        if let Some(path) = remove_pin
            && self
                .config
                .favorites
                .iter()
                .any(|pinned| same_path(pinned, &path))
        {
            self.toggle_pin(path);
        }

        if pin_current
            && !self
                .config
                .favorites
                .iter()
                .any(|pinned| same_path(pinned, &current_dir))
        {
            self.toggle_pin(current_dir);
        }

        if close {
            self.settings_open = false;
        }
    }

    fn open_properties(&mut self, path: PathBuf) {
        if let Some(previous) = self.properties.take() {
            previous.cancel.store(true, AtomicOrdering::Relaxed);
        }

        let request_id = self.next_properties_request_id;
        self.next_properties_request_id = self.next_properties_request_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));

        self.properties = Some(PropertiesState {
            request_id,
            path: path.clone(),
            loading: true,
            data: None,
            error: None,
            cancel: cancel.clone(),
        });
        fs_ops::spawn_load_properties(
            self.ctx.clone(),
            self.fs_tx.clone(),
            request_id,
            path,
            cancel,
        );
    }

    fn close_properties(&mut self) {
        if let Some(properties) = self.properties.take() {
            properties.cancel.store(true, AtomicOrdering::Relaxed);
        }
    }

    fn show_properties(&mut self) {
        let Some(properties) = &self.properties else {
            return;
        };

        let mut close = false;
        let mut copy_path = false;
        let name = properties
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| properties.path.display().to_string());

        let modal =
            egui::Modal::new(egui::Id::unique("hexplorer_properties")).show(&self.ctx, |ui| {
                ui.set_width(610.0);
                ui.heading("Propiedades");
                ui.add_space(4.0);
                ui.label(RichText::new(name).size(15.0).strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(properties.path.display().to_string())
                            .monospace()
                            .size(10.5)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(properties.path.display().to_string());
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);

                if properties.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Calculando propiedades y tamaño…").weak());
                    });
                } else if let Some(error) = &properties.error {
                    ui.label(
                        RichText::new(error)
                            .color(ui.visuals().error_fg_color)
                            .strong(),
                    );
                } else if let Some(data) = &properties.data {
                    egui::Grid::new("hexplorer_properties_grid")
                        .num_columns(2)
                        .spacing([18.0, 7.0])
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label(RichText::new("Tipo").strong());
                            ui.label(path_kind_label(&data.path, data.is_dir));
                            ui.end_row();

                            ui.label(RichText::new("Tamaño exacto").strong());
                            ui.label(format!("{} bytes ({})", data.size, format_size(data.size)));
                            ui.end_row();

                            if data.is_dir {
                                ui.label(RichText::new("Contenido").strong());
                                ui.label(format!(
                                    "{} · {}",
                                    count_noun(data.files, "archivo", "archivos"),
                                    count_noun(data.folders, "carpeta", "carpetas")
                                ));
                                ui.end_row();
                            }

                            ui.label(RichText::new("Creado").strong());
                            ui.label(format_full_datetime(data.created));
                            ui.end_row();

                            ui.label(RichText::new("Modificado").strong());
                            ui.label(format_full_datetime(data.modified));
                            ui.end_row();

                            ui.label(RichText::new("Accedido").strong());
                            ui.label(format_full_datetime(data.accessed));
                            ui.end_row();

                            ui.label(RichText::new("Solo lectura").strong());
                            ui.label(yes_no(data.readonly));
                            ui.end_row();

                            ui.label(RichText::new("Oculto").strong());
                            ui.label(yes_no(data.hidden));
                            ui.end_row();

                            ui.label(RichText::new("Sistema").strong());
                            ui.label(yes_no(data.system));
                            ui.end_row();
                        });
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Copiar ruta").clicked() {
                        copy_path = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Cerrar").clicked() {
                            close = true;
                        }
                    });
                });
            });

        if modal.should_close() {
            close = true;
        }
        if copy_path {
            let path = properties.path.clone();
            self.copy_paths_text(vec![path]);
        }
        if close {
            self.close_properties();
        }
    }

    fn reload_all_tabs_for_visibility(&mut self) {
        let reloads: Vec<(usize, PathBuf, String, bool)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                (
                    index,
                    tab.current_dir.clone(),
                    tab.filter.clone(),
                    tab.search.active,
                )
            })
            .collect();

        for (index, path, filter, search_active) in reloads {
            self.load_tab(index, path, false);

            let tab = &mut self.tabs[index];
            if filter.is_empty() {
                continue;
            }

            tab.filter = filter;
            if search_active {
                tab.search.active = true;
            } else {
                tab.apply_filter();
            }
        }
    }

    fn content_bg(&self) -> Color32 {
        content_bg(self.dark_mode)
    }

    fn visibility_options(&self) -> VisibilityOptions {
        VisibilityOptions {
            show_hidden: self.config.show_hidden,
            show_system: self.config.show_system,
        }
    }
}

impl eframe::App for HexplorerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_fs_messages();
        self.poll_search_messages();
        self.poll_preview_messages();
        self.poll_integration_messages();
        self.thumbnails.poll(&self.ctx);
        self.handle_shortcuts();

        self.show_top_bar(ui);
        self.sync_search();
        self.sync_preview();
        self.show_status_bar(ui);
        self.show_sidebar(ui);
        self.show_preview_panel(ui);
        self.show_central(ui);
        self.show_dialog();
        self.show_settings();
        self.show_properties();
        self.show_defender_result();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.content_bg().to_normalized_gamma_f32()
    }
}

#[derive(Debug)]
enum ToolbarAction {
    Back,
    Forward,
    Up,
    Reload,
    Navigate(PathBuf),
    OpenSettings,
    ToggleSearch,
    TogglePreview,
}

#[derive(Debug)]
enum TabAction {
    Open { path: PathBuf, is_dir: bool },
    Retry,
    Context(ContextAction),
    SetColumns(ColumnSettings),
}

#[derive(Debug)]
enum ContextAction {
    Open {
        path: PathBuf,
        is_dir: bool,
    },
    Copy(Vec<PathBuf>),
    Cut(Vec<PathBuf>),
    Paste {
        target_dir: PathBuf,
    },
    Rename {
        path: PathBuf,
    },
    CopyPath(Vec<PathBuf>),
    Integration(IntegrationAction),
    Delete {
        paths: Vec<PathBuf>,
        permanent: bool,
    },
    NewFolder {
        parent: PathBuf,
    },
    TogglePin(PathBuf),
    Properties(PathBuf),
    Refresh,
}

struct TabUiOptions<'a> {
    has_clipboard: bool,
    hide_known_extensions: bool,
    view_mode: ViewMode,
    columns: &'a ColumnSettings,
    pinned: &'a HashSet<String>,
    integrations: &'a AvailableIntegrations,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardMode {
    Copy,
    Cut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardShortcut {
    Copy,
    Cut,
    Paste,
    ShiftDelete,
}

#[derive(Clone, Debug)]
struct FileClipboard {
    mode: ClipboardMode,
    paths: Vec<PathBuf>,
}

struct OperationState {
    id: u64,
    title: String,
    done: usize,
    total: usize,
    clear_clipboard_on_success: bool,
    prune_clipboard_paths: Vec<PathBuf>,
}

#[derive(Default)]
struct SearchState {
    active: bool,
    loading: bool,
    found: usize,
    errors: usize,
    truncated: bool,
    error: Option<String>,
    request_id: Option<u64>,
    started_query: String,
    cancel: Option<Arc<AtomicBool>>,
    results: Vec<EntryInfo>,
}

#[derive(Default)]
struct PreviewState {
    visible: bool,
    requested_path: Option<PathBuf>,
    request_id: u64,
    loading: bool,
    data: Option<PreviewData>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
}

struct PropertiesState {
    request_id: u64,
    path: PathBuf,
    loading: bool,
    data: Option<PropertiesData>,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
}

struct DefenderResultState {
    path: PathBuf,
    result: Result<String, String>,
}

struct Marquee {
    start: egui::Pos2,
    current: egui::Pos2,
    dragging: bool,
    base: Option<HashSet<PathBuf>>,
}

enum Dialog {
    Rename {
        path: PathBuf,
        input: String,
        error: Option<String>,
        focus: bool,
    },
    NewFolder {
        parent: PathBuf,
        input: String,
        error: Option<String>,
        focus: bool,
    },
    ConfirmDelete {
        paths: Vec<PathBuf>,
    },
}

enum DialogSubmit {
    Rename { path: PathBuf, new_name: String },
    NewFolder { parent: PathBuf, name: String },
    ConfirmDelete { paths: Vec<PathBuf> },
}

#[derive(Debug)]
struct Notice {
    text: String,
    is_error: bool,
}

#[derive(Clone, Debug)]
struct QuickLink {
    icon: LinkIcon,
    label: String,
    path: PathBuf,
}

#[derive(Clone, Copy, Debug)]
enum LinkIcon {
    Home,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    Favorite,
    Drive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortColumn {
    Name,
    Size,
    Modified,
    Created,
    Kind,
}

struct Tab {
    id: u64,
    current_dir: PathBuf,
    path_input: String,
    entries: Vec<EntryInfo>,
    order: Vec<usize>,
    visible: Vec<usize>,
    filter: String,
    filter_lower: String,
    filter_glob: Option<GlobMatcher>,
    sort_column: SortColumn,
    sort_ascending: bool,
    selected: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    loading: bool,
    error: Option<String>,
    history: Vec<PathBuf>,
    history_index: usize,
    pending_request: Option<u64>,
    scroll_to_selected: bool,
    scroll_to_top: bool,
    focus_path_input: bool,
    marquee: Option<Marquee>,
    search: SearchState,
}

impl Tab {
    fn new(id: u64, path: PathBuf) -> Self {
        Self {
            id,
            path_input: path.display().to_string(),
            current_dir: path.clone(),
            entries: Vec::new(),
            order: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            filter_lower: String::new(),
            filter_glob: None,
            sort_column: SortColumn::Name,
            sort_ascending: true,
            selected: HashSet::new(),
            anchor: None,
            loading: false,
            error: None,
            history: vec![path],
            history_index: 0,
            pending_request: None,
            scroll_to_selected: false,
            scroll_to_top: false,
            focus_path_input: false,
            marquee: None,
            search: SearchState::default(),
        }
    }

    fn title(&self) -> String {
        let raw = self
            .current_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.current_dir.display().to_string());

        const MAX_CHARS: usize = 28;
        if raw.chars().count() <= MAX_CHARS {
            raw
        } else {
            let mut title: String = raw.chars().take(MAX_CHARS - 1).collect();
            title.push('…');
            title
        }
    }

    fn set_entries(&mut self, entries: Vec<EntryInfo>) {
        self.entries = entries;
        self.rebuild_order();
        self.rebuild_visible();
    }

    fn active_entries(&self) -> &[EntryInfo] {
        if self.search.active {
            &self.search.results
        } else {
            &self.entries
        }
    }

    fn cancel_search(&mut self) {
        if let Some(cancel) = self.search.cancel.take() {
            cancel.store(true, AtomicOrdering::Relaxed);
        }
        self.search.loading = false;
    }

    fn set_search_active(&mut self, active: bool) {
        if self.search.active == active {
            return;
        }

        self.cancel_search();
        self.selected.clear();
        self.anchor = None;
        self.scroll_to_selected = false;

        if active {
            self.search = SearchState {
                active: true,
                ..SearchState::default()
            };
            self.filter_lower.clear();
            self.filter_glob = None;
            self.order.clear();
            self.visible.clear();
            self.scroll_to_top = true;
        } else {
            self.search = SearchState::default();
            self.filter_lower = self.filter.to_lowercase();
            self.filter_glob = search::glob_matcher(self.filter.trim());
            self.rebuild_order();
            self.rebuild_visible();
        }
    }

    fn rebuild_order(&mut self) {
        let column = self.sort_column;
        let ascending = self.sort_ascending;
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let order = &mut self.order;

        order.clear();
        order.extend(0..entries.len());
        order.sort_by(|&left, &right| {
            compare_entries(&entries[left], &entries[right], column, ascending)
        });
    }

    fn rebuild_visible(&mut self) {
        self.visible.clear();

        if self.search.active {
            self.visible.extend(self.order.iter().copied());
            return;
        }

        self.visible.reserve(self.order.len());

        if self.filter_lower.is_empty() && self.filter_glob.is_none() {
            self.visible.extend(self.order.iter().copied());
        } else {
            for &index in &self.order {
                let entry = &self.entries[index];
                let matches = if let Some(glob) = &self.filter_glob {
                    glob.is_match(&entry.name)
                } else {
                    entry.name_lower.contains(&self.filter_lower)
                };
                if matches {
                    self.visible.push(index);
                }
            }
        }
    }

    fn apply_filter(&mut self) {
        if self.search.active {
            return;
        }

        self.filter_lower = self.filter.to_lowercase();
        self.filter_glob = search::glob_matcher(self.filter.trim());
        self.rebuild_visible();
        self.prune_selection_to_visible();
    }

    fn prune_selection_to_visible(&mut self) {
        if self.selected.is_empty() {
            self.anchor = None;
            return;
        }

        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let visible_paths: HashSet<&PathBuf> = self
            .visible
            .iter()
            .filter_map(|&index| entries.get(index).map(|entry| &entry.path))
            .collect();

        self.selected.retain(|path| visible_paths.contains(path));
        if self
            .anchor
            .as_ref()
            .is_some_and(|anchor| !self.selected.contains(anchor))
        {
            self.anchor = None;
        }
    }

    fn set_sort(&mut self, column: SortColumn) {
        if self.sort_column == column {
            self.sort_ascending = !self.sort_ascending;
        } else {
            self.sort_column = column;
            self.sort_ascending = true;
        }

        self.rebuild_order();
        self.rebuild_visible();
    }

    fn select_row(&mut self, visible_position: usize, modifiers: Modifiers) {
        let Some(entry_index) = self.visible.get(visible_position).copied() else {
            return;
        };
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let Some(entry) = entries.get(entry_index) else {
            return;
        };
        let path = entry.path.clone();

        if modifiers.shift {
            if let Some(anchor) = self.anchor.clone()
                && let Some(anchor_position) = self
                    .visible
                    .iter()
                    .position(|&index| entries.get(index).is_some_and(|e| e.path == anchor))
            {
                let (start, end) = if anchor_position <= visible_position {
                    (anchor_position, visible_position)
                } else {
                    (visible_position, anchor_position)
                };

                self.selected.clear();
                for &index in &self.visible[start..=end] {
                    if let Some(entry) = entries.get(index) {
                        self.selected.insert(entry.path.clone());
                    }
                }
                return;
            }

            self.selected.clear();
            self.selected.insert(path.clone());
            self.anchor = Some(path);
        } else if modifiers.ctrl {
            if !self.selected.remove(&path) {
                self.selected.insert(path.clone());
            }
            self.anchor = Some(path);
        } else {
            self.selected.clear();
            self.selected.insert(path.clone());
            self.anchor = Some(path);
        }
    }

    fn activate_row(&mut self, visible_position: usize) -> Option<TabAction> {
        let entry_index = *self.visible.get(visible_position)?;
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let entry = entries.get(entry_index)?;
        let path = entry.path.clone();
        let is_dir = entry.is_dir;

        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path.clone());

        Some(TabAction::Open { path, is_dir })
    }

    fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }

        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let current_position = self.anchor.as_ref().and_then(|anchor| {
            self.visible.iter().position(|&index| {
                entries
                    .get(index)
                    .is_some_and(|entry| &entry.path == anchor)
            })
        });

        let new_position = match current_position {
            Some(position) => {
                (position as isize + delta).clamp(0, self.visible.len() as isize - 1) as usize
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    self.visible.len() - 1
                }
            }
        };

        let entry_index = self.visible[new_position];
        let Some(entry) = entries.get(entry_index) else {
            return;
        };
        let path = entry.path.clone();
        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path);
        self.scroll_to_selected = true;
    }

    fn select_edge(&mut self, last: bool) {
        if self.visible.is_empty() {
            return;
        }

        let position = if last { self.visible.len() - 1 } else { 0 };
        let entry_index = self.visible[position];
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let Some(entry) = entries.get(entry_index) else {
            return;
        };
        let path = entry.path.clone();
        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path);
        self.scroll_to_selected = true;
    }

    fn select_all_visible(&mut self) {
        if self.visible.is_empty() {
            return;
        }

        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        self.selected.clear();
        for &index in &self.visible {
            if let Some(entry) = entries.get(index) {
                self.selected.insert(entry.path.clone());
            }
        }

        let anchor_is_visible = self
            .anchor
            .as_ref()
            .is_some_and(|anchor| self.selected.contains(anchor));
        if !anchor_is_visible
            && let Some(entry) = self.visible.first().and_then(|&index| entries.get(index))
        {
            self.anchor = Some(entry.path.clone());
        }
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        let entries = self.active_entries();
        self.order
            .iter()
            .filter_map(|&index| {
                let path = &entries.get(index)?.path;
                self.selected.contains(path).then(|| path.clone())
            })
            .collect()
    }

    fn selected_entry(&self) -> Option<&EntryInfo> {
        let anchor = self
            .anchor
            .as_ref()
            .filter(|anchor| self.selected.contains(*anchor))?;
        self.active_entries()
            .iter()
            .find(|entry| &entry.path == anchor)
    }

    fn single_selection_path(&self) -> Option<PathBuf> {
        if self.selected.len() != 1 {
            return None;
        }
        self.anchor
            .as_ref()
            .filter(|anchor| self.selected.contains(*anchor))
            .cloned()
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
    ) -> Option<TabAction> {
        if self.loading {
            ui.add_space((ui.available_height() * 0.30).max(24.0));
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.add_space(6.0);
                ui.label(RichText::new("Leyendo carpeta…").weak());
            });
            return None;
        }

        if let Some(error) = &self.error {
            let mut retry = false;
            let error_color = ui.visuals().error_fg_color;
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("No se pudo abrir la carpeta")
                        .size(16.0)
                        .strong(),
                );
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(error).color(error_color)).wrap());
                ui.add_space(10.0);
                if ui.button("Reintentar").clicked() {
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
                    ui.label(RichText::new("No se pudo completar la búsqueda").strong());
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(error).color(error_color)).wrap());
                });
                return None;
            }

            if self.filter.trim().is_empty() {
                ui.add_space((ui.available_height() * 0.28).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Buscar en esta carpeta y sus subcarpetas").strong());
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Escribe en el cuadro de búsqueda. Se respetan las reglas de \
                             .gitignore y se omiten los archivos ocultos.",
                        )
                        .weak(),
                    );
                });
                return None;
            }

            if self.search.loading {
                ui.add_space((ui.available_height() * 0.28).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Buscando «{}»… {} encontrados",
                            self.filter.trim(),
                            self.search.found
                        ))
                        .weak(),
                    );
                });
                return None;
            }

            if self.search.results.is_empty() {
                let mut message = format!(
                    "No se encontraron coincidencias para «{}».",
                    self.filter.trim()
                );
                if self.search.errors > 0 {
                    message.push_str(&format!(
                        " {} carpeta(s) no se pudieron leer.",
                        self.search.errors
                    ));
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

    fn show_entries(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
        thumbnails: &mut ThumbnailCache,
    ) -> Option<TabAction> {
        match options.view_mode {
            ViewMode::Details => self.show_table(ui, options),
            ViewMode::List => self.show_list(ui, options),
            ViewMode::SmallIcons => self.show_icons(ui, options, thumbnails, false),
            ViewMode::LargeIcons => self.show_icons(ui, options, thumbnails, true),
        }
    }

    fn show_empty_state(
        &mut self,
        ui: &mut egui::Ui,
        options: &TabUiOptions<'_>,
    ) -> Option<TabAction> {
        let message = if self.filter.is_empty() {
            "Esta carpeta está vacía.".to_owned()
        } else {
            format!("No hay coincidencias para «{}».", self.filter)
        };
        let current_dir = self.current_dir.clone();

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
                "Clic derecho para más opciones",
                FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
        }

        let mut action = None;
        response.context_menu(|ui| {
            if ui
                .add_enabled(options.has_clipboard, egui::Button::new("Pegar"))
                .clicked()
            {
                action = Some(ContextAction::Paste {
                    target_dir: current_dir.clone(),
                });
                ui.close();
            }
            if ui.button("Nueva carpeta").clicked() {
                action = Some(ContextAction::NewFolder {
                    parent: current_dir.clone(),
                });
                ui.close();
            }
            let is_pinned = options.pinned.contains(&pinned_key(&current_dir));
            if ui
                .button(if is_pinned {
                    "Desfijar de accesos rápidos"
                } else {
                    "Fijar en accesos rápidos"
                })
                .clicked()
            {
                action = Some(ContextAction::TogglePin(current_dir.clone()));
                ui.close();
            }
            ui.separator();
            if ui.button("Copiar ruta de esta carpeta").clicked() {
                action = Some(ContextAction::CopyPath(vec![current_dir.clone()]));
                ui.close();
            }
            if empty_integrations_visible(options.integrations) {
                if let Some(integration) =
                    empty_integration_menu(ui, &current_dir, options.integrations)
                {
                    action = Some(integration);
                    ui.close();
                }
                ui.separator();
            }
            if ui.button("Propiedades de esta carpeta").clicked() {
                action = Some(ContextAction::Properties(current_dir.clone()));
                ui.close();
            }
            if ui.button("Actualizar").clicked() {
                action = Some(ContextAction::Refresh);
                ui.close();
            }
        });

        action.map(TabAction::Context)
    }

    fn show_table(&mut self, ui: &mut egui::Ui, options: &TabUiOptions<'_>) -> Option<TabAction> {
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
        let content_rect = ui.available_rect_before_wrap();
        let mut item_rects: Vec<(PathBuf, egui::Rect)> = Vec::new();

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

        let mut table = TableBuilder::new(ui)
            .id_salt((
                "hexplorer_table",
                self.id,
                search_active,
                columns.size,
                columns.modified,
                columns.created,
                columns.kind,
            ))
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .cell_margin(Margin::symmetric(7, 3))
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
        let current_dir = &self.current_dir;
        let row_height = if search_active { 36.0 } else { ROW_HEIGHT };

        table
            .header(HEADER_HEIGHT, |mut header| {
                header.col(|ui| {
                    if sort_header(
                        ui,
                        "Nombre",
                        name_sort,
                        false,
                        columns,
                        &mut pending_columns,
                    ) {
                        sort_click = Some(SortColumn::Name);
                    }
                });
                if columns.size {
                    header.col(|ui| {
                        if sort_header(ui, "Tamaño", size_sort, true, columns, &mut pending_columns)
                        {
                            sort_click = Some(SortColumn::Size);
                        }
                    });
                }
                if columns.modified {
                    header.col(|ui| {
                        if sort_header(
                            ui,
                            if compact {
                                "Modificado"
                            } else {
                                "Fecha de modificación"
                            },
                            modified_sort,
                            true,
                            columns,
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
                                "Creado"
                            } else {
                                "Fecha de creación"
                            },
                            created_sort,
                            true,
                            columns,
                            &mut pending_columns,
                        ) {
                            sort_click = Some(SortColumn::Created);
                        }
                    });
                }
                if columns.kind {
                    header.col(|ui| {
                        if sort_header(ui, "Tipo", kind_sort, false, columns, &mut pending_columns)
                        {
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

                    row.set_selected(selected.contains(&entry.path));
                    let display_name =
                        display_file_name(&entry.name, entry.is_dir, options.hide_known_extensions);

                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            paint_file_icon(ui, entry.is_dir, &entry.name);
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
                                    egui::Label::new(display_name.clone())
                                        .truncate()
                                        .selectable(false),
                                );
                                response.on_hover_text(entry.path.display().to_string());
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
                                let text = RichText::new(format_optional_datetime(entry.modified));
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
                                let text = RichText::new(format_optional_datetime(entry.created));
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
                            ui.label(entry_kind_label(entry));
                        });
                    }

                    let response = row.response();
                    item_rects.push((entry.path.clone(), response.rect));
                    if response.double_clicked() {
                        row_click = Some((visible_position, true, modifiers));
                    } else if response.clicked() {
                        row_click = Some((visible_position, false, modifiers));
                    }

                    let row_is_selected = selected.contains(&entry.path);
                    if response.secondary_clicked() {
                        context_click = Some((visible_position, row_is_selected));
                    }

                    response.context_menu(|ui| {
                        if let Some(action) = entry_context_menu(
                            ui,
                            entry,
                            row_is_selected,
                            selected,
                            current_dir,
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

    fn show_list(&mut self, ui: &mut egui::Ui, options: &TabUiOptions<'_>) -> Option<TabAction> {
        let search_active = self.search.active;
        let mut row_click: Option<(usize, bool, Modifiers)> = None;
        let mut context_click: Option<(usize, bool)> = None;
        let mut context_action: Option<ContextAction> = None;
        let modifiers = ui.input(|input| input.modifiers);
        let current_dir = self.current_dir.clone();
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
            .id_salt(("hexplorer_list", self.id, search_active))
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
                    Sense::click(),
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
                paint_entry_icon(
                    &painter,
                    icon_rect,
                    entry.is_dir,
                    &entry.name,
                    ui.visuals().dark_mode,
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
                        FontId::proportional(11.5),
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
                if response.secondary_clicked() {
                    context_click = Some((position, row_is_selected));
                }
                response.context_menu(|ui| {
                    if let Some(action) = entry_context_menu(
                        ui,
                        entry,
                        row_is_selected,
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

    fn show_icons(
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
        let modifiers = ui.input(|input| input.modifiers);
        let current_dir = self.current_dir.clone();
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
            .id_salt(("hexplorer_icons", self.id, search_active, large))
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
                            Sense::click(),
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
                                paint_entry_icon(
                                    &painter,
                                    egui::Rect::from_center_size(
                                        thumb_area.center(),
                                        Vec2::splat(58.0),
                                    ),
                                    entry.is_dir,
                                    &entry.name,
                                    visuals.dark_mode,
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
                                "Carpeta".to_owned()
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
                            paint_entry_icon(
                                &painter,
                                icon_rect,
                                entry.is_dir,
                                &entry.name,
                                visuals.dark_mode,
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

    fn scroll_offset_for_row(&self, row_height: f32) -> Option<f32> {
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

    fn handle_marquee(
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

        if let Some(pos) = pointer_pos {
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

fn pinned_key(path: &Path) -> String {
    path_key(path).to_lowercase()
}

fn display_file_name(name: &str, is_dir: bool, hide_known_extensions: bool) -> String {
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

fn compare_entries(
    left: &EntryInfo,
    right: &EntryInfo,
    column: SortColumn,
    ascending: bool,
) -> Ordering {
    let folders = right.is_dir.cmp(&left.is_dir);
    if folders != Ordering::Equal {
        return folders;
    }

    let ordering = match column {
        SortColumn::Name => left.name_lower.cmp(&right.name_lower),
        SortColumn::Size => left.size.cmp(&right.size),
        SortColumn::Modified => compare_modified(left.modified, right.modified),
        SortColumn::Created => compare_modified(left.created, right.created),
        SortColumn::Kind => entry_kind_key(left).cmp(&entry_kind_key(right)),
    }
    .then_with(|| left.name_lower.cmp(&right.name_lower));

    if ascending {
        ordering
    } else {
        ordering.reverse()
    }
}

fn compare_modified(left: Option<SystemTime>, right: Option<SystemTime>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[derive(Clone, Copy, Debug)]
enum ToolbarIcon {
    Back,
    Forward,
    Up,
    Reload,
    Recursive,
    Preview,
    ViewMode,
}

fn icon_button(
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
    let (rect, response) = ui.allocate_exact_size(Vec2::new(26.0, 24.0), sense);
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
            .rect_filled(rect, egui::CornerRadius::same(5), fill);
    }

    let icon_rect = rect.shrink(4.0);
    paint_toolbar_icon(
        icon,
        &ui.painter().with_clip_rect(icon_rect),
        icon_rect,
        color,
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    response.on_hover_text(tooltip)
}

fn paint_toolbar_icon(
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

fn tab_chip(
    ui: &mut egui::Ui,
    title: &str,
    active: bool,
    secondary: bool,
    tooltip: &str,
) -> (egui::Response, egui::Response) {
    let dark_mode = ui.visuals().dark_mode;
    let (fill, border, text_color) = if active {
        if dark_mode {
            (
                Color32::from_rgb(46, 50, 58),
                Color32::from_rgb(78, 84, 94),
                Color32::from_rgb(235, 238, 243),
            )
        } else {
            (
                Color32::from_rgb(255, 255, 255),
                Color32::from_rgb(180, 186, 196),
                Color32::from_rgb(28, 32, 38),
            )
        }
    } else if secondary {
        (
            if dark_mode {
                Color32::from_rgb(38, 42, 49)
            } else {
                Color32::from_rgb(242, 244, 248)
            },
            ui.visuals().hyperlink_color,
            if dark_mode {
                Color32::from_rgb(215, 220, 228)
            } else {
                Color32::from_rgb(46, 54, 66)
            },
        )
    } else {
        (
            if dark_mode {
                Color32::from_rgb(33, 36, 42)
            } else {
                Color32::from_rgb(236, 238, 242)
            },
            if dark_mode {
                Color32::from_rgb(52, 56, 64)
            } else {
                Color32::from_rgb(207, 211, 219)
            },
            if dark_mode {
                Color32::from_rgb(172, 178, 188)
            } else {
                Color32::from_rgb(86, 93, 104)
            },
        )
    };

    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius {
            nw: 7,
            ne: 7,
            sw: 0,
            se: 0,
        })
        .inner_margin(Margin {
            left: 9,
            right: 3,
            top: 3,
            bottom: 3,
        });

    let inner = frame
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                let mut text = RichText::new(title).size(13.0).color(text_color);
                if active {
                    text = text.strong();
                }
                let title_response = ui.add(
                    egui::Button::new(text)
                        .frame(false)
                        .min_size(Vec2::new(0.0, 22.0)),
                );
                let close_response = ui.add(
                    egui::Button::new(RichText::new("×").size(12.0).color(text_color))
                        .frame(false)
                        .small()
                        .min_size(Vec2::new(18.0, 18.0)),
                );
                (title_response, close_response)
            })
            .inner
        })
        .inner;

    (
        inner.0.on_hover_text(tooltip),
        inner.1.on_hover_text("Cerrar pestaña (Ctrl+W)"),
    )
}

fn settings_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(26.0, 24.0), Sense::click());
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Ajustes"));

    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(4),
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

fn detect_system_dark() -> bool {
    !matches!(dark_light::detect(), Ok(dark_light::Mode::Light))
}

fn effective_dark(theme: ThemeMode, system_dark: bool) -> bool {
    match theme {
        ThemeMode::System => system_dark,
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

fn sort_header(
    ui: &mut egui::Ui,
    label: &str,
    sorted: Option<bool>,
    right_aligned: bool,
    columns: ColumnSettings,
    pending_columns: &mut Option<ColumnSettings>,
) -> bool {
    let text = match sorted {
        Some(true) => format!("{label} ^"),
        Some(false) => format!("{label} v"),
        None => label.to_owned(),
    };
    let button = egui::Button::new(RichText::new(text).strong()).frame(false);
    let response = if right_aligned {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(button))
            .inner
    } else {
        ui.add(button)
    };

    response.context_menu(|ui| {
        ui.label(RichText::new("Columnas visibles").strong());
        let mut next = columns;
        let mut changed = false;
        changed |= ui.checkbox(&mut next.size, "Tamaño").changed();
        changed |= ui
            .checkbox(&mut next.modified, "Fecha de modificación")
            .changed();
        changed |= ui
            .checkbox(&mut next.created, "Fecha de creación")
            .changed();
        changed |= ui.checkbox(&mut next.kind, "Tipo").changed();
        if changed {
            *pending_columns = Some(next);
        }
        ui.separator();
        if ui.button("Restablecer columnas").clicked() {
            *pending_columns = Some(ColumnSettings::default());
            ui.close();
        }
    });

    response.clicked()
}

fn integration_path_row(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    enabled: &mut bool,
    path: &mut String,
    dark_mode: bool,
) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.checkbox(enabled, RichText::new(title).strong());
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Ruta:").weak());
        ui.add_sized(
            Vec2::new(440.0, 24.0),
            egui::TextEdit::singleline(path)
                .font(TextStyle::Monospace)
                .hint_text("Ruta del ejecutable")
                .background_color(text_edit_bg(dark_mode)),
        );
    });
    ui.label(RichText::new(hint).weak().size(10.5));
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

fn paint_link_icon(icon: LinkIcon, painter: &egui::Painter, rect: egui::Rect, color: Color32) {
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
    }
}

fn paint_file_icon(ui: &mut egui::Ui, is_dir: bool, name: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    paint_entry_icon(ui.painter(), rect, is_dir, name, ui.visuals().dark_mode);
}

fn paint_entry_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    is_dir: bool,
    name: &str,
    dark_mode: bool,
) {
    if is_dir {
        let color = if dark_mode {
            Color32::from_rgb(224, 178, 96)
        } else {
            Color32::from_rgb(190, 136, 40)
        };
        let body = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.top() + 4.0),
            egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0),
        );
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(rect.left() + 1.0, rect.top() + 2.0),
                egui::pos2(rect.left() + 8.0, rect.top() + 5.0),
            ),
            egui::CornerRadius::same(1),
            color,
        );
        painter.rect_filled(body, egui::CornerRadius::same(2), color);
    } else {
        let outline = if dark_mode {
            Color32::from_rgb(176, 182, 192)
        } else {
            Color32::from_rgb(96, 103, 114)
        };
        let accent = file_accent_color(name, dark_mode);
        let page = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 3.0, rect.top() + 1.0),
            egui::pos2(rect.right() - 2.0, rect.bottom() - 1.0),
        );
        painter.rect_stroke(
            page,
            egui::CornerRadius::same(1),
            Stroke::new(1.0, outline),
            egui::StrokeKind::Inside,
        );
        painter.line_segment(
            [
                egui::pos2(page.right() - 4.0, page.top()),
                egui::pos2(page.right() - 4.0, page.top() + 4.0),
            ],
            Stroke::new(1.0, outline),
        );
        painter.line_segment(
            [
                egui::pos2(page.right() - 4.0, page.top() + 4.0),
                egui::pos2(page.right(), page.top() + 4.0),
            ],
            Stroke::new(1.0, outline),
        );
        painter.line_segment(
            [
                egui::pos2(page.left() + 2.0, page.bottom() - 3.0),
                egui::pos2(page.right() - 2.0, page.bottom() - 3.0),
            ],
            Stroke::new(2.0, accent),
        );
    }
}

fn file_accent_color(name: &str, dark_mode: bool) -> Color32 {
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

fn muted_file_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(160, 166, 176)
    } else {
        Color32::from_rgb(118, 125, 136)
    }
}

fn default_quick_links() -> Vec<QuickLink> {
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

fn favorites_from_config(config: &Config) -> Vec<QuickLink> {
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

fn user_home() -> Option<PathBuf> {
    dirs::home_dir()
        .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty())
}

fn initial_directory() -> PathBuf {
    if let Some(argument) = env::args_os().nth(1) {
        let path = PathBuf::from(argument);
        if path.is_absolute() {
            return path;
        }
        if let Ok(current) = env::current_dir() {
            return current.join(path);
        }
    }

    user_home()
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("C:\\"))
}

fn resolve_input_path(input: &str, current_dir: &Path) -> Option<PathBuf> {
    let trimmed = input.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }

    let expanded = expand_environment_variables(trimmed);
    let path = PathBuf::from(expanded);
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

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < MB {
        format!("{:.1} KB", value / KB)
    } else if value < GB {
        format!("{:.1} MB", value / MB)
    } else if value < TB {
        format!("{:.1} GB", value / GB)
    } else {
        format!("{:.1} TB", value / TB)
    }
}

fn format_optional_datetime(value: Option<SystemTime>) -> String {
    value
        .map(|time| {
            let local: DateTime<Local> = DateTime::from(time);
            local.format("%d/%m/%Y %H:%M").to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

fn format_full_datetime(value: Option<SystemTime>) -> String {
    value
        .map(|time| {
            let local: DateTime<Local> = DateTime::from(time);
            local.format("%d/%m/%Y %H:%M:%S").to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

fn format_modified(modified: Option<SystemTime>) -> String {
    format_optional_datetime(modified)
}

fn entry_kind_label(entry: &EntryInfo) -> String {
    path_kind_label(&entry.path, entry.is_dir)
}

fn path_kind_label(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "Carpeta".to_owned();
    }

    match path.extension() {
        Some(extension) if !extension.is_empty() => {
            format!("Archivo .{}", extension.to_string_lossy().to_uppercase())
        }
        _ => "Archivo".to_owned(),
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "Sí" } else { "No" }
}

fn entry_kind_key(entry: &EntryInfo) -> String {
    if entry.is_dir {
        return "carpeta".to_owned();
    }

    entry
        .path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn extension_in(extension: &str, candidates: &[&str]) -> bool {
    candidates
        .iter()
        .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

fn count_elements(count: usize) -> String {
    if count == 1 {
        "1 elemento".to_owned()
    } else {
        format!("{count} elementos")
    }
}

fn count_selected(count: usize) -> String {
    if count == 1 {
        "1 seleccionado".to_owned()
    } else {
        format!("{count} seleccionados")
    }
}

fn count_paths(count: usize) -> String {
    if count == 1 {
        "1 ruta".to_owned()
    } else {
        format!("{count} rutas")
    }
}

fn count_noun(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

fn paths_as_text(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join("\r\n")
}

fn selected_context_paths(
    row_is_selected: bool,
    selected: &HashSet<PathBuf>,
    row_path: &Path,
) -> Vec<PathBuf> {
    if row_is_selected {
        selected.iter().cloned().collect()
    } else {
        vec![row_path.to_path_buf()]
    }
}

fn marquee_selection(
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

fn entry_integrations_visible(entry: &EntryInfo, integrations: &AvailableIntegrations) -> bool {
    let archive = !entry.is_dir && integrations::is_archive(&entry.path);
    let seven_zip = if archive {
        integrations.seven_zip_fm.is_some() || integrations.seven_zip_g.is_some()
    } else {
        integrations.seven_zip_g.is_some()
    };
    let notepad = !entry.is_dir && integrations.notepad_plus_plus.is_some();
    let vlc = (entry.is_dir || integrations::is_media(&entry.path)) && integrations.vlc.is_some();
    let terminal = entry.is_dir && integrations.terminal;

    seven_zip
        || notepad
        || vlc
        || integrations.vscode.is_some()
        || integrations.windows_defender.is_some()
        || terminal
}

fn entry_integration_menu(
    ui: &mut egui::Ui,
    entry: &EntryInfo,
    current_dir: &Path,
    integrations: &AvailableIntegrations,
) -> Option<ContextAction> {
    let mut action: Option<IntegrationAction> = None;
    let archive = !entry.is_dir && integrations::is_archive(&entry.path);

    if archive && integrations.seven_zip_available()
        || !archive && integrations.seven_zip_g.is_some()
    {
        ui.menu_button("7-Zip", |ui| {
            if archive {
                if let Some(exe) = &integrations.seven_zip_fm
                    && ui.button("Abrir comprimido").clicked()
                {
                    action = Some(IntegrationAction::SevenZipOpen {
                        exe: exe.clone(),
                        archive: entry.path.clone(),
                    });
                    ui.close();
                }
                if let Some(exe) = &integrations.seven_zip_g {
                    if ui.button("Extraer aquí").clicked() {
                        action = Some(IntegrationAction::SevenZipExtractHere {
                            exe: exe.clone(),
                            archive: entry.path.clone(),
                            destination: current_dir.to_path_buf(),
                        });
                        ui.close();
                    }
                    let folder = integrations::archive_stem(&entry.path);
                    if ui.button(format!("Extraer en «{folder}»")).clicked() {
                        action = Some(IntegrationAction::SevenZipExtractTo {
                            exe: exe.clone(),
                            archive: entry.path.clone(),
                            destination: current_dir.join(folder),
                        });
                        ui.close();
                    }
                }
            } else if let Some(exe) = &integrations.seven_zip_g {
                let archive_name = integrations::archive_name(&entry.path);
                if ui.button(format!("Añadir a «{archive_name}»")).clicked() {
                    action = Some(IntegrationAction::SevenZipAdd {
                        exe: exe.clone(),
                        archive: current_dir.join(&archive_name),
                        source: entry.path.clone(),
                    });
                    ui.close();
                }
                if ui.button("Añadir al archivo…").clicked() {
                    action = Some(IntegrationAction::SevenZipAddWizard {
                        exe: exe.clone(),
                        source: entry.path.clone(),
                    });
                    ui.close();
                }
            }
        });
    }

    if !entry.is_dir
        && let Some(exe) = &integrations.notepad_plus_plus
        && ui.button("Editar con Notepad++").clicked()
    {
        action = Some(IntegrationAction::NotepadPlusPlus {
            exe: exe.clone(),
            file: entry.path.clone(),
        });
    }

    if (entry.is_dir || integrations::is_media(&entry.path))
        && let Some(exe) = &integrations.vlc
    {
        ui.menu_button("VLC", |ui| {
            if ui.button("Reproducir con VLC").clicked() {
                action = Some(IntegrationAction::VlcPlay {
                    exe: exe.clone(),
                    target: entry.path.clone(),
                });
                ui.close();
            }
            if ui.button("Añadir a la lista de VLC").clicked() {
                action = Some(IntegrationAction::VlcEnqueue {
                    exe: exe.clone(),
                    target: entry.path.clone(),
                });
                ui.close();
            }
        });
    }

    if let Some(exe) = &integrations.vscode
        && ui.button("Abrir con VS Code").clicked()
    {
        action = Some(IntegrationAction::VsCode {
            exe: exe.clone(),
            target: entry.path.clone(),
        });
    }

    if let Some(exe) = &integrations.windows_defender
        && ui.button("Analizar con Windows Defender").clicked()
    {
        action = Some(IntegrationAction::DefenderScan {
            exe: exe.clone(),
            path: entry.path.clone(),
        });
    }

    if entry.is_dir && integrations.terminal {
        ui.menu_button("Abrir en Terminal", |ui| {
            for (label, shell) in [
                ("CMD", TerminalShell::Cmd),
                ("PowerShell", TerminalShell::PowerShell),
                ("CMD (Administrador)", TerminalShell::CmdAdmin),
                ("PowerShell (Administrador)", TerminalShell::PowerShellAdmin),
            ] {
                if ui.button(label).clicked() {
                    action = Some(IntegrationAction::Terminal {
                        shell,
                        dir: entry.path.clone(),
                    });
                    ui.close();
                }
            }
        });
    }

    action.map(ContextAction::Integration)
}

fn empty_integrations_visible(integrations: &AvailableIntegrations) -> bool {
    integrations.vscode.is_some() || integrations.terminal
}

fn empty_integration_menu(
    ui: &mut egui::Ui,
    current_dir: &Path,
    integrations: &AvailableIntegrations,
) -> Option<ContextAction> {
    let mut action: Option<IntegrationAction> = None;

    if let Some(exe) = &integrations.vscode
        && ui.button("Abrir con VS Code").clicked()
    {
        action = Some(IntegrationAction::VsCode {
            exe: exe.clone(),
            target: current_dir.to_path_buf(),
        });
    }

    if integrations.terminal {
        ui.menu_button("Abrir en Terminal", |ui| {
            for (label, shell) in [
                ("CMD", TerminalShell::Cmd),
                ("PowerShell", TerminalShell::PowerShell),
                ("CMD (Administrador)", TerminalShell::CmdAdmin),
                ("PowerShell (Administrador)", TerminalShell::PowerShellAdmin),
            ] {
                if ui.button(label).clicked() {
                    action = Some(IntegrationAction::Terminal {
                        shell,
                        dir: current_dir.to_path_buf(),
                    });
                    ui.close();
                }
            }
        });
    }

    action.map(ContextAction::Integration)
}

fn entry_context_menu(
    ui: &mut egui::Ui,
    entry: &EntryInfo,
    row_is_selected: bool,
    selected: &HashSet<PathBuf>,
    current_dir: &Path,
    options: &TabUiOptions<'_>,
) -> Option<ContextAction> {
    let mut action = None;

    if ui.button("Abrir").clicked() {
        action = Some(ContextAction::Open {
            path: entry.path.clone(),
            is_dir: entry.is_dir,
        });
    }
    ui.separator();
    if ui.button("Copiar").clicked() {
        action = Some(ContextAction::Copy(selected_context_paths(
            row_is_selected,
            selected,
            &entry.path,
        )));
    }
    if ui.button("Cortar").clicked() {
        action = Some(ContextAction::Cut(selected_context_paths(
            row_is_selected,
            selected,
            &entry.path,
        )));
    }
    if ui
        .add_enabled(options.has_clipboard, egui::Button::new("Pegar"))
        .clicked()
    {
        action = Some(ContextAction::Paste {
            target_dir: current_dir.to_path_buf(),
        });
    }
    ui.separator();
    if ui.button("Renombrar").clicked() {
        action = Some(ContextAction::Rename {
            path: entry.path.clone(),
        });
    }
    if ui.button("Copiar ruta al portapapeles").clicked() {
        action = Some(ContextAction::CopyPath(selected_context_paths(
            row_is_selected,
            selected,
            &entry.path,
        )));
    }
    if entry.is_dir {
        let is_pinned = options.pinned.contains(&pinned_key(&entry.path));
        if ui
            .button(if is_pinned {
                "Desfijar de accesos rápidos"
            } else {
                "Fijar en accesos rápidos"
            })
            .clicked()
        {
            action = Some(ContextAction::TogglePin(entry.path.clone()));
        }
    }
    if entry_integrations_visible(entry, options.integrations) {
        ui.separator();
        if let Some(integration) =
            entry_integration_menu(ui, entry, current_dir, options.integrations)
        {
            action = Some(integration);
        }
    }
    ui.separator();
    if ui.button("Propiedades").clicked() {
        action = Some(ContextAction::Properties(entry.path.clone()));
    }
    let permanent = ui.input(|input| input.modifiers.shift);
    let delete = ui
        .button("Eliminar")
        .on_hover_text("Mover a la papelera (Supr). Shift+Supr borra permanentemente.");
    if delete.clicked() {
        action = Some(ContextAction::Delete {
            paths: selected_context_paths(row_is_selected, selected, &entry.path),
            permanent,
        });
    }

    action
}

fn same_path(left: &Path, right: &Path) -> bool {
    path_key(left).eq_ignore_ascii_case(&path_key(right))
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_owned()
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    let path = path_key(path).to_lowercase();
    let root = path_key(root).to_lowercase();

    path == root || path.starts_with(&(root.clone() + "\\")) || path.starts_with(&(root + "/"))
}

fn chrome_bg(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(28, 31, 36)
    } else {
        Color32::from_rgb(238, 240, 244)
    }
}

fn content_bg(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(22, 24, 28)
    } else {
        Color32::from_rgb(249, 250, 252)
    }
}

fn text_edit_bg(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(15, 17, 20)
    } else {
        Color32::from_rgb(255, 255, 255)
    }
}

fn pane_frame(focused: bool, dark_mode: bool) -> egui::Frame {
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

fn clipboard_shortcut_from_events(
    events: &[egui::Event],
    shift: bool,
) -> Option<ClipboardShortcut> {
    let mut shortcut = None;

    for event in events {
        match event {
            egui::Event::Copy => {
                shortcut = Some(ClipboardShortcut::Copy);
            }
            egui::Event::Cut => {
                shortcut = Some(if shift {
                    ClipboardShortcut::ShiftDelete
                } else {
                    ClipboardShortcut::Cut
                });
            }
            egui::Event::Paste(_) => {
                shortcut = Some(ClipboardShortcut::Paste);
            }
            _ => {}
        }
    }

    shortcut
}

fn apply_theme(ctx: &egui::Context, dark_mode: bool) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entry(name: &str, is_dir: bool) -> EntryInfo {
        EntryInfo {
            name: name.to_owned(),
            name_lower: name.to_lowercase(),
            path: PathBuf::from(format!(r"C:\root\{name}")),
            is_dir,
            size: 0,
            created: None,
            modified: None,
            relative_location: None,
        }
    }

    #[test]
    fn integration_menu_visibility_respects_type_and_actions() {
        let archive = test_entry("copia.zip", false);
        let text = test_entry("nota.txt", false);
        let video = test_entry("video.mp4", false);
        let folder = test_entry("carpeta", true);

        let fm_only = AvailableIntegrations {
            seven_zip_fm: Some(PathBuf::from(r"C:\7-Zip\7zFM.exe")),
            ..Default::default()
        };
        assert!(entry_integrations_visible(&archive, &fm_only));
        assert!(!entry_integrations_visible(&text, &fm_only));

        let g_only = AvailableIntegrations {
            seven_zip_g: Some(PathBuf::from(r"C:\7-Zip\7zG.exe")),
            ..Default::default()
        };
        assert!(entry_integrations_visible(&archive, &g_only));
        assert!(entry_integrations_visible(&text, &g_only));

        let vlc = AvailableIntegrations {
            vlc: Some(PathBuf::from(r"C:\VLC\vlc.exe")),
            ..Default::default()
        };
        assert!(entry_integrations_visible(&video, &vlc));
        assert!(entry_integrations_visible(&folder, &vlc));
        assert!(!entry_integrations_visible(&text, &vlc));

        let notepad = AvailableIntegrations {
            notepad_plus_plus: Some(PathBuf::from(r"C:\N++\notepad++.exe")),
            ..Default::default()
        };
        assert!(entry_integrations_visible(&text, &notepad));
        assert!(!entry_integrations_visible(&folder, &notepad));

        let terminal = AvailableIntegrations {
            terminal: true,
            ..Default::default()
        };
        assert!(entry_integrations_visible(&folder, &terminal));
        assert!(!entry_integrations_visible(&text, &terminal));
        assert!(empty_integrations_visible(&terminal));
    }

    #[test]
    fn clipboard_events_map_to_file_actions() {
        let shortcut = clipboard_shortcut_from_events(&[egui::Event::Copy], false);
        assert!(matches!(shortcut, Some(ClipboardShortcut::Copy)));

        let shortcut = clipboard_shortcut_from_events(&[egui::Event::Cut], true);
        assert!(matches!(shortcut, Some(ClipboardShortcut::ShiftDelete)));

        let shortcut = clipboard_shortcut_from_events(&[egui::Event::Cut], false);
        assert!(matches!(shortcut, Some(ClipboardShortcut::Cut)));

        let shortcut =
            clipboard_shortcut_from_events(&[egui::Event::Paste("texto".to_owned())], false);
        assert!(matches!(shortcut, Some(ClipboardShortcut::Paste)));
    }

    #[test]
    fn paths_helper_uses_windows_case_insensitive_comparison() {
        assert!(same_path(
            Path::new(r"C:\Users\Demo\Carpeta\"),
            Path::new(r"c:\users\demo\carpeta")
        ));
        assert!(!same_path(Path::new(r"C:\A"), Path::new(r"C:\B")));

        let text = paths_as_text(&[PathBuf::from(r"C:\A"), PathBuf::from(r"C:\B")]);
        assert_eq!(text, "C:\\A\r\nC:\\B");
    }

    #[test]
    fn known_extensions_hide_only_for_files() {
        assert_eq!(display_file_name("nota.txt", false, true), "nota");
        assert_eq!(display_file_name("nota.txt", false, false), "nota.txt");
        assert_eq!(display_file_name("carpeta.txt", true, true), "carpeta.txt");
        assert_eq!(display_file_name("datos.xyz", false, true), "datos.xyz");
        assert_eq!(
            display_file_name("archivo.tar.gz", false, true),
            "archivo.tar"
        );
        assert_eq!(display_file_name(".gitignore", false, true), ".gitignore");
        assert_eq!(
            display_file_name("sin_extension", false, true),
            "sin_extension"
        );
    }

    #[test]
    fn empty_click_and_marquee_drag_update_selection() {
        let ctx = egui::Context::default();
        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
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
        ];

        let run_frame =
            |ctx: &egui::Context, tab: &mut Tab, time: f64, events: Vec<egui::Event>| {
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

        let press = |pos: egui::Pos2| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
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

        run_frame(&ctx, &mut tab, 0.0, press(egui::pos2(300.0, 300.0)));
        assert!(tab.marquee.is_some());
        run_frame(
            &ctx,
            &mut tab,
            0.1,
            vec![egui::Event::PointerMoved(egui::pos2(50.0, 50.0))],
        );
        assert!(tab.selected.contains(Path::new(r"C:\root\a")));
        assert!(tab.selected.contains(Path::new(r"C:\root\b")));
        run_frame(&ctx, &mut tab, 0.2, release(egui::pos2(50.0, 50.0)));
        assert!(tab.marquee.is_none());
        assert_eq!(tab.selected.len(), 2);

        run_frame(&ctx, &mut tab, 0.3, press(egui::pos2(300.0, 300.0)));
        run_frame(&ctx, &mut tab, 0.4, release(egui::pos2(300.0, 300.0)));
        assert!(tab.selected.is_empty());
    }

    #[test]
    fn marquee_selects_intersecting_items() {
        let items = vec![
            (
                PathBuf::from(r"C:\a"),
                egui::Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::splat(10.0)),
            ),
            (
                PathBuf::from(r"C:\b"),
                egui::Rect::from_min_size(egui::pos2(12.0, 0.0), Vec2::splat(10.0)),
            ),
            (
                PathBuf::from(r"C:\c"),
                egui::Rect::from_min_size(egui::pos2(30.0, 0.0), Vec2::splat(10.0)),
            ),
        ];
        let selection_rect = egui::Rect::from_min_max(egui::pos2(5.0, 5.0), egui::pos2(15.0, 15.0));

        let selection = marquee_selection(&None, &items, selection_rect);
        assert!(selection.contains(Path::new(r"C:\a")));
        assert!(selection.contains(Path::new(r"C:\b")));
        assert!(!selection.contains(Path::new(r"C:\c")));

        let base = Some(HashSet::from([PathBuf::from(r"C:\c")]));
        let selection = marquee_selection(&base, &items, selection_rect);
        assert!(selection.contains(Path::new(r"C:\a")));
        assert!(selection.contains(Path::new(r"C:\c")));
    }

    #[test]
    fn pinned_keys_are_case_insensitive() {
        assert_eq!(
            pinned_key(Path::new(r"C:\Users\Demo\Carpeta\")),
            pinned_key(Path::new(r"c:\users\demo\carpeta"))
        );
    }

    #[test]
    fn search_results_can_be_selected_for_preview() {
        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.search.active = true;
        tab.search.results = vec![EntryInfo {
            name: "nota.md".to_owned(),
            name_lower: "nota.md".to_owned(),
            path: PathBuf::from(r"C:\root\docs\nota.md"),
            is_dir: false,
            size: 25,
            created: None,
            modified: None,
            relative_location: Some("docs".to_owned()),
        }];
        tab.rebuild_order();
        tab.rebuild_visible();
        tab.select_row(0, Modifiers::NONE);

        assert_eq!(
            tab.single_selection_path().as_deref(),
            Some(Path::new(r"C:\root\docs\nota.md"))
        );
        assert_eq!(tab.selected_paths().len(), 1);
    }
}
