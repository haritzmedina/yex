use std::collections::{HashSet, VecDeque};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Key, Layout, Margin, Modifiers, RichText, Stroke, Vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::config::{Config, IntegrationEntry};
use crate::fs_ops::{
    self, ConflictChoice, ConflictResponse, DriveInfo, FsMessage, OperationOutcome, TransferMode,
    TransferRequest, VisibilityOptions,
};
use crate::integrations::{
    self, AvailableIntegrations, DetectedIntegrations, IntegrationAction, IntegrationMessage,
};
use crate::native_clipboard;
use crate::network;
use crate::preview::{self, PreviewContent, PreviewData, PreviewMessage};
use crate::search::{self, SearchMessage, SearchTask};
use crate::shell;
use crate::state::clipboard::{ClipboardShortcut, FileClipboard, clipboard_shortcut_from_events};
use crate::state::tab::{ContextAction, SearchState, Tab, TabAction};
use crate::taskbar::TransferTelemetry;
use crate::thumbnails::ThumbnailCache;
use crate::trash_bin::TrashBinMessage;
use crate::ui::modals::{
    CloseConfirmationState, ConflictState, DefenderResultState, Dialog, PropertiesState,
    SettingsSection, SmbLoginState,
};
use crate::ui::sidebar::{QuickLink, default_quick_links, favorites_from_config};
use crate::ui::theme::{
    apply_theme, border_color, content_bg, detect_system_dark, effective_dark, surface_base,
};
use crate::ui::toolbar::ToolbarAction;
use crate::ui::trash_bin::TrashBinState;
use crate::ui::views::{DragPayload, pinned_key};
use crate::undo::{self, UndoAction};
use crate::updater::{self, UpdateInfo, UpdateMessage, UpdateStatus};
use crate::util::{
    count_elements, count_selected, format_modified, format_size, path_is_within, same_path,
    user_home,
};
use crate::watcher::FileWatcher;

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(200);
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(180);
const DEBOUNCE_REPAINT: Duration = Duration::from_millis(50);

pub struct YexApp {
    pub(crate) ctx: egui::Context,
    pub(crate) config: Config,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active_tab: usize,
    pub(crate) split_view: bool,
    pub(crate) secondary_tab: usize,
    pub(crate) focused_left: bool,
    pub(crate) next_tab_id: u64,
    pub(crate) next_request_id: u64,
    pub(crate) fs_tx: Sender<FsMessage>,
    pub(crate) fs_rx: Receiver<FsMessage>,
    pub(crate) drives: Vec<DriveInfo>,
    pub(crate) remote_drives: HashSet<char>,
    pub(crate) drives_loading: bool,
    pub(crate) file_watcher: Option<FileWatcher>,
    pub(crate) native_paste_down: bool,
    pub(crate) native_drag_active: bool,
    pub(crate) dragging_tab: Option<usize>,
    pub(crate) tab_drag_delta: f32,
    pub(crate) quick_links: Vec<QuickLink>,
    pub(crate) favorites: Vec<QuickLink>,
    pub(crate) notice: Option<Notice>,
    pub(crate) dark_mode: bool,
    pub(crate) system_dark: bool,
    pub(crate) settings_open: bool,
    pub(crate) settings_section: SettingsSection,
    pub(crate) importing_pins: bool,
    pub(crate) file_clipboard: Option<FileClipboard>,
    pub(crate) active_operation: Option<OperationState>,
    pub(crate) next_operation_id: u64,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) search_tx: Sender<SearchMessage>,
    pub(crate) search_rx: Receiver<SearchMessage>,
    pub(crate) preview_tx: Sender<PreviewMessage>,
    pub(crate) preview_rx: Receiver<PreviewMessage>,
    pub(crate) preview: PreviewState,
    pub(crate) next_preview_request_id: u64,
    pub(crate) thumbnails: ThumbnailCache,
    pub(crate) properties: Option<PropertiesState>,
    pub(crate) next_properties_request_id: u64,
    pub(crate) integration_tx: Sender<IntegrationMessage>,
    pub(crate) integration_rx: Receiver<IntegrationMessage>,
    pub(crate) detecting_integrations: bool,
    pub(crate) detecting_integrations_manual: bool,
    pub(crate) available_integrations: AvailableIntegrations,
    pub(crate) defender_scanning: bool,
    pub(crate) defender_result: Option<DefenderResultState>,
    pub(crate) smb_login: Option<SmbLoginState>,
    pub(crate) conflicts: VecDeque<ConflictState>,
    pub(crate) close_confirmation: Option<CloseConfirmationState>,
    pub(crate) window_hwnd: isize,
    pub(crate) background_close: bool,
    pub(crate) close_when_operation_ends: bool,
    pub(crate) transfer_active: Vec<OperationState>,
    pub(crate) transfer_queue: VecDeque<QueuedTransfer>,
    pub(crate) transfer_panel_minimized: bool,
    pub(crate) undo_stack: VecDeque<UndoAction>,
    pub(crate) undo_in_progress: bool,
    pub(crate) restore_pending: bool,
    pub(crate) update_tx: Sender<UpdateMessage>,
    pub(crate) update_rx: Receiver<UpdateMessage>,
    pub(crate) update_status: UpdateStatus,
    pub(crate) update_info: Option<UpdateInfo>,
    pub(crate) update_dialog_open: bool,
    pub(crate) trash_bin: Option<TrashBinState>,
    pub(crate) trash_bin_tx: Sender<TrashBinMessage>,
    pub(crate) trash_bin_rx: Receiver<TrashBinMessage>,
    pub(crate) transfer_registry: Arc<Mutex<Vec<Arc<TransferTelemetry>>>>,
    pub(crate) taskbar_monitor_running: Arc<AtomicBool>,
    pub(crate) transfers_in_flight: Arc<AtomicUsize>,
    pub(crate) batch_total: Arc<AtomicUsize>,
    pub(crate) batch_failures: Arc<AtomicUsize>,
    pub(crate) ui_suspended: Arc<AtomicBool>,
}

impl YexApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_path: Option<PathBuf>,
        initial_select: Option<PathBuf>,
        system_fonts: crate::ui::fonts::SystemFonts,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        crate::ui::fonts::install(&ctx, system_fonts);
        let file_watcher = FileWatcher::new(&ctx).ok();
        let config = Config::load();
        let restore_session = initial_path.is_none()
            && config.restore_session
            && !config.last_session_tabs.is_empty();
        let session_tabs = config.last_session_tabs.clone();
        let system_dark = detect_system_dark();
        let dark_mode = effective_dark(config.theme, system_dark);
        apply_theme(&ctx, dark_mode);

        let (fs_tx, fs_rx) = mpsc::channel();
        let (search_tx, search_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();
        let (integration_tx, integration_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel();
        let (trash_bin_tx, trash_bin_rx) = mpsc::channel();
        let favorites = favorites_from_config(&config);
        let hwnd = cc
            .window_handle()
            .ok()
            .and_then(|handle| match handle.as_raw() {
                RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
                _ => None,
            });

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
            remote_drives: HashSet::new(),
            drives_loading: false,
            file_watcher,
            native_paste_down: false,
            native_drag_active: false,
            dragging_tab: None,
            tab_drag_delta: 0.0,
            quick_links: default_quick_links(),
            favorites,
            notice: None,
            dark_mode,
            system_dark,
            settings_open: false,
            settings_section: SettingsSection::default(),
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
            available_integrations: AvailableIntegrations::default(),
            defender_scanning: false,
            defender_result: None,
            smb_login: None,
            conflicts: VecDeque::new(),
            close_confirmation: None,
            window_hwnd: hwnd.unwrap_or(0),
            background_close: false,
            close_when_operation_ends: false,
            transfer_active: Vec::new(),
            transfer_queue: VecDeque::new(),
            transfer_panel_minimized: false,
            undo_stack: VecDeque::new(),
            undo_in_progress: false,
            restore_pending: restore_session,
            update_tx,
            update_rx,
            update_status: UpdateStatus::Idle,
            update_info: None,
            update_dialog_open: false,
            trash_bin: None,
            trash_bin_tx,
            trash_bin_rx,
            transfer_registry: Arc::new(Mutex::new(Vec::new())),
            taskbar_monitor_running: Arc::new(AtomicBool::new(false)),
            transfers_in_flight: Arc::new(AtomicUsize::new(0)),
            batch_total: Arc::new(AtomicUsize::new(0)),
            batch_failures: Arc::new(AtomicUsize::new(0)),
            ui_suspended: Arc::new(AtomicBool::new(false)),
        };

        let initial = initial_path.unwrap_or_else(initial_directory);
        app.open_new_tab(initial);
        if let Some(select) = initial_select
            && let Some(tab) = app.tabs.first_mut()
        {
            tab.pending_select = Some(select);
        }
        if restore_session {
            fs_ops::spawn_filter_session_tabs(app.ctx.clone(), app.fs_tx.clone(), session_tabs);
        }
        app.request_drives();
        app.refresh_available_integrations();
        app.start_integration_detection(false);
        if app.config.auto_check_updates && !updater::is_packaged_msix() {
            app.start_update_check(true);
        }
        app
    }

    pub(crate) fn active(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    pub(crate) fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    pub(crate) fn open_new_tab(&mut self, path: PathBuf) {
        let tab_id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.wrapping_add(1);

        self.tabs.push(Tab::new(tab_id, path.clone()));
        self.tabs.last_mut().expect("tab").folders_first = self.config.folders_first;
        self.active_tab = self.tabs.len() - 1;
        let tab_index = self.active_tab;
        self.load_tab(tab_index, path, false);
    }

    pub(crate) fn new_tab(&mut self) {
        let path = self
            .tabs
            .get(self.active_tab)
            .map(|tab| tab.current_dir.clone())
            .unwrap_or_else(initial_directory);
        self.open_new_tab(path);
    }

    pub(crate) fn close_tab(&mut self, index: usize) {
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

    pub(crate) fn close_other_tabs(&mut self, keep: usize) {
        if keep >= self.tabs.len() {
            return;
        }

        let mut keep = keep;
        while self.tabs.len() > 1 {
            let remove = if keep == 0 { 1 } else { 0 };
            self.close_tab(remove);
            if remove < keep {
                keep -= 1;
            }
        }

        self.split_view = false;
        self.focused_left = true;
        self.active_tab = 0;
        self.secondary_tab = 0;
    }

    pub(crate) fn cycle_tab(&mut self, forward: bool) {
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

    pub(crate) fn pane_tabs(&self) -> (usize, usize) {
        if !self.split_view {
            (self.active_tab, self.active_tab)
        } else if self.focused_left {
            (self.active_tab, self.secondary_tab)
        } else {
            (self.secondary_tab, self.active_tab)
        }
    }

    pub(crate) fn focus_pane(&mut self, left: bool) {
        if !self.split_view {
            self.focused_left = true;
            return;
        }
        if self.focused_left != left {
            std::mem::swap(&mut self.active_tab, &mut self.secondary_tab);
            self.focused_left = left;
        }
    }

    pub(crate) fn toggle_split(&mut self) {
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

    pub(crate) fn reload_tab(&mut self, tab_index: usize) {
        let Some(path) = self.tabs.get(tab_index).map(|tab| tab.current_dir.clone()) else {
            return;
        };
        self.load_tab(tab_index, path, false);
    }

    pub(crate) fn navigate_tab(&mut self, tab_index: usize, path: PathBuf) {
        self.load_tab(tab_index, path, true);
    }

    /// Inicia una carga en segundo plano. Las respuestas antiguas se descartan
    /// comparando el id de petición guardado en la pestaña.
    pub(crate) fn load_tab(&mut self, tab_index: usize, path: PathBuf, push_history: bool) {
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
            tab.path_edit_mode = false;
            tab.path_select_all = false;
            tab.focus_path_input = false;
            tab.filter_focus_input = false;
            tab.filter_select_all = false;
            tab.type_ahead.clear();
            tab.type_ahead_at = None;
            tab.pending_select = None;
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

    pub(crate) fn navigate_active(&mut self, path: PathBuf) {
        self.load_tab(self.active_tab, path, true);
    }

    pub(crate) fn reload_active(&mut self) {
        let path = self.active().current_dir.clone();
        self.load_tab(self.active_tab, path, false);
    }

    pub(crate) fn go_back(&mut self) {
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

    pub(crate) fn go_forward(&mut self) {
        let tab = self.active();
        let new_index = tab.history_index + 1;
        let Some(path) = tab.history.get(new_index).cloned() else {
            return;
        };

        self.active_mut().history_index = new_index;
        self.load_tab(self.active_tab, path, false);
    }

    pub(crate) fn go_up(&mut self) {
        let Some(parent) = network::parent_path(&self.active().current_dir) else {
            return;
        };
        self.navigate_active(parent);
    }

    pub(crate) fn open_entry(&mut self, path: PathBuf, is_dir: bool) {
        if is_dir {
            self.navigate_active(path);
        } else {
            self.notice = None;
            fs_ops::spawn_open_path(self.ctx.clone(), self.fs_tx.clone(), path);
        }
    }

    pub(crate) fn request_drives(&mut self) {
        if self.drives_loading {
            return;
        }
        self.drives_loading = true;
        fs_ops::spawn_load_drives(self.ctx.clone(), self.fs_tx.clone());
    }

    pub(crate) fn import_windows_pins(&mut self) {
        if self.importing_pins {
            return;
        }
        self.importing_pins = true;
        fs_ops::spawn_import_windows_pins(self.ctx.clone(), self.fs_tx.clone());
    }

    pub(crate) fn poll_fs_messages(&mut self) {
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
                FsMessage::SessionTabsLoaded { paths } => {
                    if !self.restore_pending {
                        continue;
                    }
                    self.restore_pending = false;
                    if paths.is_empty() {
                        continue;
                    }
                    for tab in &mut self.tabs {
                        tab.cancel_search();
                    }
                    self.tabs.clear();
                    self.active_tab = 0;
                    self.secondary_tab = 0;
                    self.split_view = false;
                    self.focused_left = true;
                    for path in paths {
                        self.open_new_tab(path);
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
                    let mut auth_request = None;
                    {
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
                                tab.select_pending();
                            }
                            Err(error) => {
                                tab.entries.clear();
                                tab.order.clear();
                                tab.visible.clear();
                                tab.selected.clear();
                                tab.anchor = None;
                                tab.error = Some(error.message);
                                auth_request = error.auth;
                            }
                        }
                    }

                    if let Some(auth) = auth_request {
                        self.open_smb_login(tab_id, auth);
                    }
                }
                FsMessage::SmbConnectFinished {
                    tab_id,
                    target,
                    result,
                } => {
                    let Some(mut state) = self.smb_login.take() else {
                        continue;
                    };
                    if state.tab_id != tab_id {
                        self.smb_login = Some(state);
                        continue;
                    }

                    match result {
                        Ok(()) => {
                            state.pending = false;
                            if let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) {
                                self.load_tab(index, target, false);
                            }
                        }
                        Err(error) => {
                            state.pending = false;
                            state.error = Some(error);
                            self.smb_login = Some(state);
                        }
                    }
                }
                FsMessage::DrivesLoaded { drives } => {
                    self.drives = drives;
                    self.drives_loading = false;
                    self.remote_drives = self
                        .drives
                        .iter()
                        .filter(|drive| drive.remote)
                        .filter_map(|drive| network::drive_letter(&drive.path))
                        .collect();
                    self.thumbnails
                        .set_network_drives(self.remote_drives.clone());
                    if let Some(watcher) = &mut self.file_watcher {
                        watcher.set_network_drives(self.remote_drives.clone());
                    }
                    self.sync_file_watcher();
                }
                FsMessage::OpenFinished { error } => {
                    if let Some(error) = error {
                        self.notice = Some(Notice {
                            text: error,
                            is_error: true,
                        });
                    }
                }
                FsMessage::FileCreated { path, result } => match result {
                    Ok(()) => {
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        self.set_notice(format!("Archivo «{name}» creado."), false);
                        self.record_undo(Some(UndoAction::Create {
                            created: vec![path.clone()],
                        }));
                        if let Some(parent) = path.parent() {
                            self.refresh_tabs_for_dirs(&[parent.to_path_buf()]);
                        }
                        if let Some(exe) = self.available_integrations.notepad_plus_plus.clone() {
                            self.run_integration_action(IntegrationAction::NotepadPlusPlus {
                                exe,
                                file: path,
                            });
                        }
                    }
                    Err(error) => self.set_error(error),
                },
                FsMessage::OperationProgress {
                    op_id,
                    done,
                    total,
                    bytes_done,
                    bytes_total,
                    bytes_per_sec,
                    current_file,
                } => {
                    if let Some(operation) = self
                        .transfer_active
                        .iter_mut()
                        .find(|operation| operation.id == op_id)
                    {
                        operation.done = done;
                        operation.total = total;
                        operation.bytes_done = bytes_done;
                        operation.bytes_total = bytes_total;
                        operation.bytes_per_sec = bytes_per_sec;
                        operation.current_file = current_file.clone();
                        operation.speed_samples.push_back(bytes_per_sec as f32);
                        while operation.speed_samples.len() > 60 {
                            operation.speed_samples.pop_front();
                        }
                    }
                    if let Some(operation) = &mut self.active_operation
                        && operation.id == op_id
                    {
                        operation.done = done;
                        operation.total = total;
                        operation.bytes_done = bytes_done;
                        operation.bytes_total = bytes_total;
                        operation.bytes_per_sec = bytes_per_sec;
                        operation.current_file = current_file;
                    }
                }
                FsMessage::ConflictRequest {
                    op_id,
                    info,
                    response,
                } => {
                    if self
                        .transfer_active
                        .iter()
                        .any(|operation| operation.id == op_id)
                    {
                        self.conflicts.push_back(ConflictState {
                            op_id,
                            info,
                            response,
                            apply_to_all: false,
                        });
                    } else {
                        let _ = response.send(ConflictResponse {
                            choice: ConflictChoice::Cancel,
                            apply_to_all: false,
                        });
                    }
                }
                FsMessage::OperationFinished { op_id, outcome } => {
                    let mut index = 0;
                    while index < self.conflicts.len() {
                        if self.conflicts[index].op_id == op_id {
                            let conflict = self.conflicts.remove(index).expect("conflicto");
                            let _ = conflict.response.send(ConflictResponse {
                                choice: ConflictChoice::Cancel,
                                apply_to_all: false,
                            });
                        } else {
                            index += 1;
                        }
                    }

                    if let Some(position) = self
                        .transfer_active
                        .iter()
                        .position(|operation| operation.id == op_id)
                    {
                        let operation = self.transfer_active.remove(position);
                        let success = outcome.error.is_none()
                            && outcome.errors.is_empty()
                            && !outcome.cancelled;
                        if success {
                            if operation.clear_clipboard_on_success {
                                self.file_clipboard = None;
                            }
                            if operation.clear_native_file_list_on_success {
                                native_clipboard::clear_file_list_if_present();
                                self.file_clipboard = None;
                            }
                        }

                        if !self.background_close {
                            self.refresh_tabs_for_dirs(&outcome.refresh_dirs);
                            self.record_undo(outcome.undo.clone());
                            self.show_operation_outcome(&outcome);
                        }
                        if self.close_when_operation_ends
                            && self.transfers_in_flight.load(AtomicOrdering::Acquire) == 0
                        {
                            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        self.pump_transfer_queue();
                        continue;
                    }

                    let Some(operation) = self.active_operation.take() else {
                        continue;
                    };
                    if operation.id != op_id {
                        self.active_operation = Some(operation);
                        continue;
                    }

                    let success =
                        outcome.error.is_none() && outcome.errors.is_empty() && !outcome.cancelled;
                    if success {
                        if operation.clear_clipboard_on_success {
                            self.file_clipboard = None;
                        }
                        if operation.clear_native_file_list_on_success {
                            native_clipboard::clear_file_list_if_present();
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

                    if self.close_when_operation_ends {
                        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        continue;
                    }

                    self.refresh_tabs_for_dirs(&outcome.refresh_dirs);
                    self.record_undo(outcome.undo.clone());
                    self.show_operation_outcome(&outcome);
                }
                FsMessage::UndoFinished { outcome } => {
                    self.undo_in_progress = false;
                    self.refresh_tabs_for_dirs(&outcome.refresh_dirs);
                    if let Some(error) = outcome.error {
                        self.set_error(error);
                    } else {
                        self.set_notice(outcome.summary, false);
                    }
                }
                FsMessage::Notice { text, is_error } => {
                    self.notice = Some(Notice { text, is_error });
                }
            }
        }
    }

    pub(crate) fn poll_integration_messages(&mut self) {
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
                IntegrationMessage::Available { available } => {
                    self.available_integrations = available;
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

    pub(crate) fn start_integration_detection(&mut self, manual: bool) {
        if self.detecting_integrations {
            return;
        }
        self.detecting_integrations = true;
        self.detecting_integrations_manual = manual;
        integrations::spawn_detect_integrations(self.ctx.clone(), self.integration_tx.clone());
    }

    pub(crate) fn apply_detected_integrations(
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

    pub(crate) fn refresh_available_integrations(&mut self) {
        integrations::spawn_refresh_available(
            self.ctx.clone(),
            self.integration_tx.clone(),
            self.config.integrations.clone(),
        );
    }

    pub(crate) fn run_integration_action(&mut self, action: IntegrationAction) {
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

    pub(crate) fn set_notice(&mut self, text: impl Into<String>, is_error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            is_error,
        });
    }

    pub(crate) fn set_error(&mut self, text: impl Into<String>) {
        self.set_notice(text, true);
    }

    pub(crate) fn start_update_check(&mut self, silent: bool) {
        if updater::is_packaged_msix() {
            return;
        }
        if matches!(
            self.update_status,
            UpdateStatus::Checking | UpdateStatus::Downloading
        ) {
            return;
        }
        self.update_status = UpdateStatus::Checking;
        updater::spawn_check(self.ctx.clone(), self.update_tx.clone(), silent);
    }

    pub(crate) fn start_update_download(&mut self, url: String, expected_size: u64) {
        if updater::is_packaged_msix() {
            return;
        }
        self.update_status = UpdateStatus::Downloading;
        updater::spawn_download(self.ctx.clone(), self.update_tx.clone(), url, expected_size);
    }

    pub(crate) fn poll_update_messages(&mut self) {
        while let Ok(message) = self.update_rx.try_recv() {
            match message {
                UpdateMessage::Checked { result, silent } => match result {
                    Ok(Some(info)) => {
                        self.update_info = Some(info.clone());
                        self.update_status = UpdateStatus::Available;
                        if !silent {
                            self.set_notice(
                                format!("Actualización {} disponible.", info.tag),
                                false,
                            );
                        }
                    }
                    Ok(None) => {
                        self.update_info = None;
                        self.update_status = UpdateStatus::UpToDate;
                        if !silent {
                            self.set_notice("Estás en la última versión.", false);
                        }
                    }
                    Err(error) => {
                        self.update_status = UpdateStatus::Error(error);
                        if !silent {
                            self.set_error("No se pudo comprobar si hay actualizaciones.");
                        }
                    }
                },
                UpdateMessage::DownloadFailed(error) => {
                    self.set_error(format!("No se pudo actualizar: {error}"));
                    self.update_status = UpdateStatus::Error(error);
                }
            }
        }
    }

    fn record_undo(&mut self, undo: Option<UndoAction>) {
        const UNDO_LIMIT: usize = 30;
        let Some(action) = undo else {
            return;
        };
        if self.undo_stack.len() >= UNDO_LIMIT {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(action);
    }

    pub(crate) fn undo_last(&mut self) {
        if self.undo_in_progress {
            self.set_notice(
                "Espera a que termine de deshacerse la última acción.",
                false,
            );
            return;
        }
        let Some(action) = self.undo_stack.pop_back() else {
            self.set_notice("No hay acciones que deshacer.", false);
            return;
        };

        self.undo_in_progress = true;
        self.set_notice("Deshaciendo…", false);
        undo::spawn_undo(self.ctx.clone(), self.fs_tx.clone(), action);
    }

    pub(crate) fn show_operation_outcome(&mut self, outcome: &OperationOutcome) {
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
            if outcome.cancelled {
                self.set_notice(text, false);
            } else {
                self.set_error(text);
            }
        } else if !text.is_empty() {
            self.set_notice(text, !outcome.cancelled);
        }
    }

    pub(crate) fn begin_operation(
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
            bytes_done: 0,
            bytes_total: 0,
            bytes_per_sec: 0.0,
            current_file: PathBuf::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            pause: Arc::new(AtomicBool::new(false)),
            started_at: Instant::now(),
            speed_samples: VecDeque::new(),
            transfer: None,
            clear_clipboard_on_success,
            clear_native_file_list_on_success: false,
            prune_clipboard_paths,
        });
        Some(op_id)
    }

    pub(crate) fn enqueue_transfer(
        &mut self,
        sources: Vec<PathBuf>,
        target_dir: PathBuf,
        mode: TransferMode,
        clear_clipboard_on_success: bool,
        clear_native_file_list_on_success: bool,
    ) {
        if sources.is_empty() {
            return;
        }

        let op_id = self.next_operation_id;
        self.next_operation_id = self.next_operation_id.wrapping_add(1);
        let queued = QueuedTransfer {
            id: op_id,
            sources,
            target_dir,
            mode,
            clear_clipboard_on_success,
            clear_native_file_list_on_success,
        };

        if self.transfer_active.is_empty() && self.transfer_queue.is_empty() {
            self.batch_total.store(0, AtomicOrdering::Relaxed);
            self.batch_failures.store(0, AtomicOrdering::Relaxed);
        }

        if self.transfer_active.is_empty() {
            self.start_transfer(queued);
        } else {
            self.transfer_queue.push_back(queued);
            let queued_count = self.transfer_queue.len();
            self.set_notice(
                format!(
                    "Transferencia añadida a la cola · {} en cola.",
                    queued_count
                ),
                false,
            );
        }
    }

    fn start_transfer(&mut self, queued: QueuedTransfer) {
        let op_id = queued.id;
        let verb = if queued.mode == TransferMode::Copy {
            "Copiando"
        } else {
            "Moviendo"
        };
        let title = format!("{verb} {}…", count_elements(queued.sources.len()));
        let mode = queued.mode;
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let telemetry = Arc::new(TransferTelemetry::new(pause.clone()));

        self.transfer_active.push(OperationState {
            id: op_id,
            title,
            done: 0,
            total: 0,
            bytes_done: 0,
            bytes_total: 0,
            bytes_per_sec: 0.0,
            current_file: PathBuf::new(),
            cancel: cancel.clone(),
            pause: pause.clone(),
            started_at: Instant::now(),
            speed_samples: VecDeque::new(),
            transfer: Some(TransferInfo { mode }),
            clear_clipboard_on_success: queued.clear_clipboard_on_success,
            clear_native_file_list_on_success: queued.clear_native_file_list_on_success,
            prune_clipboard_paths: Vec::new(),
        });

        if let Ok(mut registry) = self.transfer_registry.lock() {
            registry.push(telemetry.clone());
        }
        self.transfers_in_flight
            .fetch_add(1, AtomicOrdering::AcqRel);
        self.batch_total.fetch_add(1, AtomicOrdering::Relaxed);

        crate::taskbar::start_monitor(
            self.window_hwnd,
            self.transfer_registry.clone(),
            self.taskbar_monitor_running.clone(),
        );

        fs_ops::spawn_copy_move(
            self.ctx.clone(),
            self.fs_tx.clone(),
            TransferRequest {
                op_id,
                sources: queued.sources,
                target_dir: queued.target_dir,
                mode,
                cancel,
                pause,
                telemetry,
                ui_suspended: self.ui_suspended.clone(),
                in_flight: self.transfers_in_flight.clone(),
                batch_failures: self.batch_failures.clone(),
            },
        );
    }

    pub(crate) fn pump_transfer_queue(&mut self) {
        if self.transfer_active.is_empty()
            && let Some(queued) = self.transfer_queue.pop_front()
        {
            self.start_transfer(queued);
        }
    }

    pub(crate) fn start_queued_now(&mut self, id: u64) {
        if let Some(position) = self
            .transfer_queue
            .iter()
            .position(|queued| queued.id == id)
            && let Some(queued) = self.transfer_queue.remove(position)
        {
            self.start_transfer(queued);
        }
    }

    pub(crate) fn remove_queued(&mut self, id: u64) {
        self.transfer_queue.retain(|queued| queued.id != id);
    }

    pub(crate) fn refresh_tabs_for_dirs(&mut self, dirs: &[PathBuf]) {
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

    pub(crate) fn poll_file_watcher(&mut self) {
        let Some(watcher) = &mut self.file_watcher else {
            return;
        };
        let affected = watcher.poll();
        if affected.is_empty() {
            return;
        }

        let (left, right) = self.pane_tabs();
        let mut reloads = Vec::new();
        for index in [left, right] {
            if reloads.contains(&index) {
                continue;
            }
            let tab = &self.tabs[index];
            if affected
                .iter()
                .any(|directory| same_path(directory, &tab.current_dir))
            {
                reloads.push(index);
            }
        }

        if reloads.is_empty() {
            return;
        }

        self.ctx.request_repaint();
        for index in reloads {
            if self.tabs[index].search.active {
                self.restart_search_for_tab(index);
            } else {
                self.reload_tab(index);
            }
        }
    }

    pub(crate) fn sync_file_watcher(&mut self) {
        if self.file_watcher.is_none() {
            return;
        }
        let (left, right) = self.pane_tabs();
        let mut paths = Vec::new();
        for index in [left, right] {
            if let Some(tab) = self.tabs.get(index)
                && !paths
                    .iter()
                    .any(|existing: &PathBuf| same_path(existing, &tab.current_dir))
            {
                paths.push(tab.current_dir.clone());
            }
        }
        if let Some(watcher) = &mut self.file_watcher {
            watcher.update_paths(&paths);
        }
    }

    pub(crate) fn sync_search(&mut self) {
        let index = self.active_tab;
        if !self.tabs[index].search.active {
            return;
        }

        let query = self.tabs[index].filter.trim().to_owned();
        if query.is_empty() {
            let tab = &mut self.tabs[index];
            let needs_reset = !tab.search.started_query.is_empty()
                || tab.search.loading
                || tab.search.pending_since.is_some()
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

        let mut waiting = false;
        {
            let tab = &mut self.tabs[index];
            if tab.search.started_query == query && tab.search.pending_since.is_none() {
                return;
            }

            if tab.search.pending_query.as_deref() != Some(query.as_str()) {
                tab.cancel_search();
                tab.search.request_id = None;
                tab.search.started_query.clear();
                tab.search.pending_query = Some(query.clone());
                tab.search.pending_since = Some(Instant::now());
                tab.search.loading = true;
            }

            if tab
                .search
                .pending_since
                .is_some_and(|since| since.elapsed() >= SEARCH_DEBOUNCE)
            {
                tab.search.pending_query = None;
                tab.search.pending_since = None;
                tab.search.loading = false;
            } else {
                waiting = true;
            }
        }

        if waiting {
            self.ctx.request_repaint_after(DEBOUNCE_REPAINT);
            return;
        }

        self.start_search_for_tab(index, query);
    }

    pub(crate) fn start_search_for_tab(&mut self, index: usize, query: String) {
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

    pub(crate) fn restart_search_for_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || !self.tabs[index].search.active {
            return;
        }

        let query = self.tabs[index].filter.trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.start_search_for_tab(index, query);
    }

    pub(crate) fn poll_search_messages(&mut self) {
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

    pub(crate) fn sync_preview(&mut self) {
        if !self.preview.visible {
            self.preview.pending_path = None;
            self.preview.pending_since = None;
            return;
        }

        let Some(path) = self.active().single_selection_path() else {
            self.preview.pending_path = None;
            self.preview.pending_since = None;
            if self.preview.requested_path.is_some()
                || self.preview.loading
                || self.preview.data.is_some()
                || self.preview.error.is_some()
            {
                self.clear_preview();
            }
            return;
        };

        if self.preview.requested_path.as_deref() == Some(path.as_path()) {
            self.preview.pending_path = None;
            self.preview.pending_since = None;
            return;
        }

        if self.preview.pending_path.as_deref() != Some(path.as_path()) {
            self.preview.pending_path = Some(path.clone());
            self.preview.pending_since = Some(Instant::now());
        }

        if self
            .preview
            .pending_since
            .is_some_and(|since| since.elapsed() >= PREVIEW_DEBOUNCE)
        {
            self.preview.pending_path = None;
            self.preview.pending_since = None;
            self.start_preview(path);
        } else {
            self.ctx.request_repaint_after(DEBOUNCE_REPAINT);
        }
    }

    pub(crate) fn start_preview(&mut self, path: PathBuf) {
        let request_id = self.next_preview_request_id;
        self.next_preview_request_id = self.next_preview_request_id.wrapping_add(1);

        self.preview.request_id = request_id;
        self.preview.requested_path = Some(path.clone());
        self.preview.loading = true;
        self.preview.data = None;
        self.preview.texture = None;
        self.preview.error = None;
        self.preview.pending_path = None;
        self.preview.pending_since = None;

        preview::spawn_preview(self.ctx.clone(), self.preview_tx.clone(), request_id, path);
    }

    pub(crate) fn clear_preview(&mut self) {
        self.preview.request_id = 0;
        self.preview.requested_path = None;
        self.preview.loading = false;
        self.preview.data = None;
        self.preview.texture = None;
        self.preview.error = None;
        self.preview.pending_path = None;
        self.preview.pending_since = None;
    }

    pub(crate) fn poll_preview_messages(&mut self) {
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
                            format!("yex_preview_{request_id}"),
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

    pub(crate) fn selected_paths(&self) -> Vec<PathBuf> {
        self.active().selected_paths()
    }

    pub(crate) fn delete_paths(&mut self, paths: Vec<PathBuf>, permanent: bool) {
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

    pub(crate) fn delete_selection(&mut self, permanent: bool) {
        let paths = self.selected_paths();
        self.delete_paths(paths, permanent);
    }

    pub(crate) fn execute_permanent_delete(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }

        let Some(op_id) = self.begin_operation("Eliminando permanentemente…", false, paths.clone())
        else {
            return;
        };

        fs_ops::spawn_delete_permanent(self.ctx.clone(), self.fs_tx.clone(), op_id, paths);
    }

    pub(crate) fn open_rename_dialog(&mut self, path: PathBuf) {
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

    pub(crate) fn rename_selected(&mut self) {
        let paths = self.selected_paths();
        match paths.as_slice() {
            [] => {}
            [path] => self.open_rename_dialog(path.clone()),
            _ => self.set_error("Selecciona un único elemento para renombrar."),
        }
    }

    pub(crate) fn execute_rename(&mut self, path: PathBuf, new_name: String) {
        let Some(op_id) = self.begin_operation("Renombrando…", false, Vec::new()) else {
            return;
        };

        fs_ops::spawn_rename(self.ctx.clone(), self.fs_tx.clone(), op_id, path, new_name);
    }

    pub(crate) fn open_new_folder_dialog(&mut self, parent: PathBuf) {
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

    pub(crate) fn open_new_notepad_file_dialog(&mut self, parent: PathBuf) {
        self.dialog = Some(Dialog::NewNotepadFile {
            parent,
            input: "notas.txt".to_owned(),
            error: None,
            focus: true,
        });
    }

    pub(crate) fn execute_create_folder(&mut self, parent: PathBuf, name: String) {
        let Some(op_id) = self.begin_operation("Creando carpeta…", false, Vec::new()) else {
            return;
        };

        fs_ops::spawn_create_folder(self.ctx.clone(), self.fs_tx.clone(), op_id, parent, name);
    }

    pub(crate) fn execute_create_file(&mut self, parent: PathBuf, name: String) {
        fs_ops::spawn_create_file(self.ctx.clone(), self.fs_tx.clone(), parent, name);
    }

    pub(crate) fn pinned_path_keys(&self) -> HashSet<String> {
        self.config
            .favorites
            .iter()
            .map(|path| pinned_key(path))
            .collect()
    }

    pub(crate) fn toggle_pin(&mut self, path: PathBuf) {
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

    pub(crate) fn apply_context_action(&mut self, action: ContextAction, tab_index: usize) {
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
            ContextAction::NewNotepadFile { parent } => self.open_new_notepad_file_dialog(parent),
            ContextAction::OpenNewTab { path } => self.open_new_tab(path),
            ContextAction::TogglePin(path) => self.toggle_pin(path),
            ContextAction::Properties(path) => self.open_properties(path),
            ContextAction::Refresh => self.reload_tab(tab_index),
        }
    }

    pub(crate) fn open_entry_in_tab(&mut self, tab_index: usize, path: PathBuf, is_dir: bool) {
        if is_dir {
            self.navigate_tab(tab_index, path);
        } else {
            self.notice = None;
            fs_ops::spawn_open_path(self.ctx.clone(), self.fs_tx.clone(), path);
        }
    }

    pub(crate) fn handle_tab_action_for(&mut self, tab_index: usize, action: TabAction) {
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
            TabAction::Drop {
                source_tab_id,
                paths,
                target_dir,
                copy,
            } => {
                if source_tab_id != self.tabs[tab_index].id {
                    self.drop_paths(paths, target_dir, copy, false);
                }
            }
            TabAction::ExternalDrop {
                paths,
                target_dir,
                copy,
            } => self.drop_paths(paths, target_dir, copy, false),
        }
    }

    pub(crate) fn drop_paths(
        &mut self,
        paths: Vec<PathBuf>,
        target_dir: PathBuf,
        copy: bool,
        from_native_move: bool,
    ) {
        if paths.is_empty() {
            return;
        }

        let mode = if copy {
            TransferMode::Copy
        } else {
            TransferMode::Move
        };
        self.enqueue_transfer(paths, target_dir, mode, false, from_native_move);
    }

    pub(crate) fn handle_shortcuts(&mut self) {
        let ctrl_v_down =
            self.ctx.input(|input| input.focused) && native_clipboard::ctrl_v_is_down();
        let native_paste_edge = ctrl_v_down && !self.native_paste_down;
        self.native_paste_down = ctrl_v_down;

        let mut clipboard_shortcut = self
            .ctx
            .input(|input| clipboard_shortcut_from_events(&input.events, input.modifiers.shift));

        if self.dialog.is_some()
            || self.settings_open
            || self.properties.is_some()
            || self.smb_login.is_some()
            || self.trash_bin.is_some()
            || !self.conflicts.is_empty()
            || self.close_confirmation.is_some()
        {
            return;
        }

        let ctx = self.ctx.clone();

        let previous_tab = ctx
            .input_mut(|input| input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Tab));
        let next_tab = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Tab));
        let new_tab = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::T));
        let new_window = ctx.input(|input| !input.modifiers.shift && !input.modifiers.alt)
            && ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::N));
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
        if new_window {
            let path = self.active().current_dir.clone();
            if let Err(error) = open_new_window(&path) {
                self.set_error(error);
            }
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
        let focus_filter = ctx.input(|input| !input.modifiers.shift && !input.modifiers.alt)
            && ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::F));
        if focus_path {
            let tab = self.active_mut();
            tab.path_edit_mode = true;
            tab.path_input = tab.current_dir.display().to_string();
            tab.path_select_all = true;
            tab.focus_path_input = true;
        }
        if focus_filter {
            let tab = self.active_mut();
            tab.filter_select_all = !tab.filter.is_empty();
            tab.filter_focus_input = true;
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
            let undo = ctx.input(|input| !input.modifiers.shift)
                && ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Z));
            if undo {
                self.undo_last();
            }

            let switch_pane_tab =
                ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Tab));
            if switch_pane_tab && self.split_view {
                self.focus_pane(!self.focused_left);
            }

            let typed = ctx.input(|input| {
                if input.modifiers.ctrl || input.modifiers.alt || input.modifiers.command {
                    String::new()
                } else {
                    input
                        .events
                        .iter()
                        .filter_map(|event| {
                            if let egui::Event::Text(text) = event {
                                Some(text.as_str())
                            } else {
                                None
                            }
                        })
                        .collect::<String>()
                }
            });
            let typed: String = typed.chars().filter(|ch| ch.is_alphanumeric()).collect();
            if !typed.is_empty() {
                let index = self.active_tab;
                self.tabs[index].type_ahead(&typed);
            }

            let ctrl_v_consumed = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::V));
            if clipboard_shortcut.is_none()
                && (native_paste_edge || ctrl_v_consumed)
                && native_clipboard::is_file_list_available()
            {
                clipboard_shortcut = Some(ClipboardShortcut::Paste);
            }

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
                let mut selected: Vec<PathBuf> =
                    self.tabs[active_tab].selected.iter().cloned().collect();
                selected.sort_by_key(|path| path.to_string_lossy().to_lowercase());
                if selected.is_empty() {
                    self.open_properties(self.tabs[active_tab].current_dir.clone());
                } else {
                    self.open_native_properties(selected);
                }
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

    pub(crate) fn apply_toolbar_action(&mut self, action: ToolbarAction) {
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

    pub(crate) fn toggle_preview(&mut self) {
        self.preview.visible = !self.preview.visible;
        if self.preview.visible {
            self.sync_preview();
        }
    }

    pub(crate) fn open_settings(&mut self) {
        self.settings_open = true;
    }

    pub(crate) fn open_network_dialog(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        self.dialog = Some(Dialog::ConnectNetwork {
            input: r"\\".to_owned(),
            save: true,
            error: None,
            focus: true,
        });
    }

    pub(crate) fn open_smb_login(&mut self, tab_id: u64, auth: network::SmbAuthRequest) {
        if self.smb_login.is_some() {
            return;
        }
        self.smb_login = Some(SmbLoginState {
            tab_id,
            target: auth.target,
            server: auth.server,
            remote: auth.remote,
            user: String::new(),
            password: String::new(),
            remember: true,
            pending: false,
            error: None,
            focus: true,
        });
    }

    pub(crate) fn show_status_bar(&mut self, ui: &mut egui::Ui) {
        let mut dismiss_notice = false;
        let mut toggle_transfer_panel = false;
        let mut open_update_dialog = false;
        let dark_mode = self.dark_mode;
        let base = surface_base(dark_mode);
        let border = border_color(dark_mode);

        let panel_response = egui::Panel::bottom("yex_status")
            .exact_size(26.0)
            .frame(
                egui::Frame::NONE
                    .fill(base)
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| {
                let tab = &self.tabs[self.active_tab];
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 26.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

                        if self.defender_scanning {
                            ui.label(
                                RichText::new("Analizando con Windows Defender…")
                                    .size(12.0)
                                    .weak(),
                            );
                            status_divider(ui, border);
                        }

                        if let Some(operation) = &self.active_operation
                            && self.transfer_active.is_empty()
                            && self.transfer_queue.is_empty()
                        {
                            ui.label(RichText::new(&operation.title).size(12.0).strong());
                            if operation.total > 0 {
                                let fraction = operation.done as f32 / operation.total as f32;
                                ui.add(
                                    egui::ProgressBar::new(fraction)
                                        .desired_width(140.0)
                                        .desired_height(16.0)
                                        .text(
                                            RichText::new(format!(
                                                "{} / {}",
                                                operation.done.min(operation.total),
                                                operation.total
                                            ))
                                            .size(11.5),
                                        ),
                                );
                            } else {
                                ui.label(RichText::new("Preparando…").size(12.0).weak());
                            }
                        } else if tab.loading {
                            ui.label(RichText::new("Leyendo carpeta…").size(12.0).weak());
                        } else if tab.error.is_some() {
                            let color = ui.visuals().error_fg_color;
                            ui.label(
                                RichText::new("No se pudo cargar la carpeta")
                                    .size(12.0)
                                    .color(color)
                                    .strong(),
                            );
                        } else if tab.search.active {
                            if tab.filter.trim().is_empty() {
                                ui.label(
                                    RichText::new(
                                        "Búsqueda recursiva activa. Escribe un término.",
                                    )
                                    .size(12.0)
                                    .weak(),
                                );
                            } else if tab.search.loading {
                                ui.label(
                                    RichText::new(format!(
                                        "Buscando en subcarpetas… {} encontrados",
                                        tab.search.found
                                    ))
                                    .size(12.0)
                                    .weak(),
                                );
                            } else if tab.search.error.is_some() {
                                let color = ui.visuals().error_fg_color;
                                ui.label(
                                    RichText::new("Error en la búsqueda")
                                        .size(12.0)
                                        .color(color)
                                        .strong(),
                                );
                            } else {
                                let total = tab.search.results.len();
                                let mut text = if total == 1 {
                                    "1 resultado en subcarpetas".to_owned()
                                } else {
                                    format!("{total} resultados en subcarpetas")
                                };
                                if tab.search.truncated {
                                    text.push_str(&format!(
                                        " · límite de {}",
                                        search::result_limit()
                                    ));
                                }
                                if tab.search.errors > 0 {
                                    text.push_str(&format!(
                                        " · {} sin acceso",
                                        tab.search.errors
                                    ));
                                }
                                ui.label(RichText::new(text).size(12.0));
                                if !tab.selected.is_empty() {
                                    status_divider(ui, border);
                                    ui.label(
                                        RichText::new(count_selected(tab.selected.len()))
                                            .size(12.0),
                                    );
                                }
                            }
                        } else {
                            let total = tab.entries.len();
                            let shown = tab.visible.len();
                            let count_text = if tab.filter.is_empty() {
                                count_elements(total)
                            } else {
                                format!(
                                    "{} de {}",
                                    count_elements(shown),
                                    count_elements(total)
                                )
                            };
                            ui.label(RichText::new(count_text).size(12.0));

                            if !tab.selected.is_empty() {
                                status_divider(ui, border);
                                ui.label(
                                    RichText::new(count_selected(tab.selected.len())).size(12.0),
                                );

                                let (selected_files, selected_bytes) = tab
                                    .entries
                                    .iter()
                                    .filter(|entry| {
                                        !entry.is_dir && tab.selected.contains(&entry.path)
                                    })
                                    .fold((0usize, 0u64), |(count, bytes), entry| {
                                        (count + 1, bytes.saturating_add(entry.size))
                                    });
                                if selected_files > 0 {
                                    status_divider(ui, border);
                                    ui.label(
                                        RichText::new(format_size(selected_bytes))
                                            .size(12.0)
                                            .weak(),
                                    );
                                }
                            }
                        }

                        if self.split_view {
                            status_divider(ui, border);
                            ui.label(
                                RichText::new(if self.focused_left {
                                    "Panel izquierdo"
                                } else {
                                    "Panel derecho"
                                })
                                .weak()
                                .size(12.0),
                            )
                            .on_hover_text("F6 cambia el panel activo");
                        }

                        if let Some(notice) = &self.notice {
                            status_divider(ui, border);
                            let color = if notice.is_error {
                                ui.visuals().error_fg_color
                            } else {
                                ui.visuals().weak_text_color()
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&notice.text).size(12.0).color(color),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&notice.text);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×").size(12.0).color(color),
                                    )
                                    .frame(false)
                                    .small()
                                    .min_size(Vec2::new(16.0, 16.0)),
                                )
                                .on_hover_text("Descartar aviso")
                                .clicked()
                            {
                                dismiss_notice = true;
                            }
                        }

                        // Zona derecha: solo se renderiza si hay actualización o transferencia activa.
                        let transferring =
                            !self.transfer_active.is_empty() || !self.transfer_queue.is_empty();
                        if self.update_info.is_some() || transferring {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;

                                if let Some(info) = &self.update_info {
                                    let response = ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(format!(
                                                    "Actualización {} disponible",
                                                    info.tag
                                                ))
                                                .strong()
                                                .size(12.0)
                                                .color(ui.visuals().hyperlink_color),
                                            )
                                            .frame(false)
                                            .small(),
                                        )
                                        .on_hover_text("Ver notas y actualizar");
                                    if response.clicked() {
                                        open_update_dialog = true;
                                    }
                                }

                                if self.update_info.is_some() && transferring {
                                    status_divider(ui, border);
                                }

                                if transferring {
                                    let active = self.transfer_active.len();
                                    let queued = self.transfer_queue.len();
                                    let all_copy = self.transfer_active.iter().all(|operation| {
                                        operation
                                            .transfer
                                            .as_ref()
                                            .is_some_and(|info| info.mode == TransferMode::Copy)
                                    });
                                    let all_move = self.transfer_active.iter().all(|operation| {
                                        operation
                                            .transfer
                                            .as_ref()
                                            .is_some_and(|info| info.mode == TransferMode::Move)
                                    });
                                    let verb = if active == 0 {
                                        "Transferencias"
                                    } else if all_copy {
                                        "Copiando"
                                    } else if all_move {
                                        "Moviendo"
                                    } else {
                                        "Transfiriendo"
                                    };
                                    let summary = if queued > 0 {
                                        format!("{verb} {active} · {queued} en cola")
                                    } else if active > 1 {
                                        format!("{verb} {active}")
                                    } else {
                                        verb.to_owned()
                                    };
                                    let bytes_done: u64 = self
                                        .transfer_active
                                        .iter()
                                        .map(|operation| operation.bytes_done)
                                        .sum();
                                    let bytes_total: u64 = self
                                        .transfer_active
                                        .iter()
                                        .map(|operation| operation.bytes_total)
                                        .sum();
                                    let (fraction, progress_text) = if bytes_total > 0 {
                                        (
                                            (bytes_done as f32 / bytes_total as f32).clamp(0.0, 1.0),
                                            format!(
                                                "{} / {}",
                                                format_size(bytes_done.min(bytes_total)),
                                                format_size(bytes_total)
                                            ),
                                        )
                                    } else {
                                        (0.0, "Preparando…".to_owned())
                                    };

                                    if status_transfer_indicator(
                                        ui,
                                        &summary,
                                        &progress_text,
                                        fraction,
                                        dark_mode,
                                    )
                                    .clicked()
                                    {
                                        toggle_transfer_panel = true;
                                    }
                                }
                            });
                        }
                    },
                );
            });

        // Borde superior limpio de 1 px sobre la barra de estado.
        let rect = panel_response.response.rect;
        ui.painter().line_segment(
            [
                egui::pos2(rect.left(), rect.top() + 0.5),
                egui::pos2(rect.right(), rect.top() + 0.5),
            ],
            Stroke::new(1.0, border),
        );

        if dismiss_notice {
            self.notice = None;
        }
        if toggle_transfer_panel {
            self.transfer_panel_minimized = !self.transfer_panel_minimized;
        }
        if open_update_dialog {
            self.update_dialog_open = true;
        }
    }

    pub(crate) fn show_preview_panel(&mut self, ui: &mut egui::Ui) {
        if !self.preview.visible {
            return;
        }

        let mut close = false;
        let dark_mode = self.dark_mode;
        let base = surface_base(dark_mode);
        let selection_count = self.active().selected.len();

        egui::Panel::right("yex_preview")
            .default_size(360.0)
            .min_size(250.0)
            .max_size(680.0)
            .resizable(true)
            .frame(
                egui::Frame::NONE
                    .fill(base)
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
                                .id_salt("yex_preview_text")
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

    pub(crate) fn open_native_properties(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let ctx = self.ctx.clone();
        let tx = self.fs_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("yex-properties".to_owned())
            .spawn(move || {
                if let Err(error) = shell::show_properties_many(&paths) {
                    let _ = tx.send(FsMessage::Notice {
                        text: error,
                        is_error: true,
                    });
                    ctx.request_repaint();
                }
            });
        if let Err(error) = spawned {
            self.set_error(format!(
                "No se pudo abrir el diálogo de propiedades de Windows: {error}"
            ));
        }
    }

    pub(crate) fn open_properties(&mut self, path: PathBuf) {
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

    pub(crate) fn close_properties(&mut self) {
        if let Some(properties) = self.properties.take() {
            properties.cancel.store(true, AtomicOrdering::Relaxed);
        }
    }

    pub(crate) fn reload_all_tabs_for_visibility(&mut self) {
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

    pub(crate) fn content_bg(&self) -> Color32 {
        content_bg(self.dark_mode)
    }

    pub(crate) fn overlay_open(&self) -> bool {
        self.dialog.is_some()
            || self.settings_open
            || self.update_dialog_open
            || self.properties.is_some()
            || self.smb_login.is_some()
            || self.trash_bin.is_some()
            || !self.conflicts.is_empty()
            || self.defender_result.is_some()
            || self.close_confirmation.is_some()
    }

    fn handle_close_request(&mut self) {
        if !self.ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        if self.close_confirmation.is_some() {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            return;
        }
        if !self.transfer_active.is_empty() || !self.transfer_queue.is_empty() {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_confirmation = Some(CloseConfirmationState);
        }
    }

    pub(crate) fn continue_in_background(&mut self) {
        self.persist_session();
        while let Some(queued) = self.transfer_queue.pop_front() {
            self.start_transfer(queued);
        }
        if self.transfer_active.is_empty() {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        let in_flight = self.transfers_in_flight.clone();
        let failures = self.batch_failures.clone();
        let total = self.batch_total.clone();
        let mode = self
            .transfer_active
            .first()
            .and_then(|operation| operation.transfer.as_ref())
            .map(|info| info.mode)
            .unwrap_or(TransferMode::Copy);
        let hwnd = self.window_hwnd;

        let spawned = std::thread::Builder::new()
            .name("yex-background-close".to_owned())
            .spawn(move || {
                while in_flight.load(AtomicOrdering::Acquire) > 0 {
                    std::thread::sleep(Duration::from_millis(100));
                }

                let total = total.load(AtomicOrdering::Relaxed);
                let failures = failures.load(AtomicOrdering::Relaxed);
                let moving = mode == TransferMode::Move;
                let title = if failures > 0 {
                    if moving {
                        "Error al mover"
                    } else {
                        "Error al copiar"
                    }
                } else if moving {
                    "Movimiento completado"
                } else {
                    "Copia completada"
                };
                let body = if total <= 1 {
                    if failures > 0 {
                        "La transferencia no se completó correctamente.".to_owned()
                    } else {
                        "Transferencia completada.".to_owned()
                    }
                } else if failures > 0 {
                    format!("{failures} de {total} transferencias con error.")
                } else {
                    format!("{total} transferencias completadas.")
                };

                crate::taskbar::notify_native(hwnd, title, &body, failures > 0);
                std::thread::sleep(Duration::from_secs(5));
                std::process::exit(0);
            });

        if spawned.is_err() {
            self.set_error("No se pudo iniciar el cierre en segundo plano.");
            return;
        }

        self.background_close = true;
        self.ui_suspended.store(true, AtomicOrdering::Relaxed);
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    pub(crate) fn restore_view_focus(&mut self) {
        self.ctx.memory_mut(|memory| memory.stop_text_input());
    }

    fn persist_session(&mut self) {
        // Si el filtrado de la sesión anterior aún no ha terminado, no la
        // sobrescribimos con la pestaña provisional de arranque.
        if self.restore_pending {
            self.config.save_blocking();
            return;
        }

        let mut seen = HashSet::new();
        self.config.last_session_tabs = self
            .tabs
            .iter()
            .filter(|tab| seen.insert(tab.current_dir.to_string_lossy().to_lowercase()))
            .map(|tab| tab.current_dir.clone())
            .collect();
        self.config.save_blocking();
    }

    pub(crate) fn visibility_options(&self) -> VisibilityOptions {
        VisibilityOptions {
            show_hidden: self.config.show_hidden,
            show_system: self.config.show_system,
        }
    }

    fn maybe_start_native_drag(&mut self, frame: &eframe::Frame) {
        if self.native_drag_active {
            return;
        }
        let Some(payload) = egui::DragAndDrop::payload::<DragPayload>(&self.ctx) else {
            return;
        };
        let pointer_left_window = self.ctx.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::PointerGone))
                || input
                    .pointer
                    .interact_pos()
                    .is_some_and(|position| !input.content_rect().contains(position))
        });
        let primary_down = self.ctx.input(|input| input.pointer.primary_down());
        if !pointer_left_window || !primary_down {
            return;
        }

        let paths = payload.paths.clone();
        if paths.is_empty() {
            return;
        }
        egui::DragAndDrop::clear_payload(&self.ctx);
        self.native_drag_active = true;
        let ctx = self.ctx.clone();
        let result = drag::start_drag(
            frame,
            drag::DragItem::Files(paths),
            drag::Image::Raw(include_bytes!("../assets/drag-preview.png").to_vec()),
            move |_result, _position| ctx.request_repaint(),
            drag::Options {
                mode: drag::DragMode::Copy,
                ..Default::default()
            },
        );
        self.native_drag_active = false;
        if let Err(error) = result {
            self.set_error(format!(
                "No se pudo iniciar el arrastre hacia otra aplicación: {error}"
            ));
        }
    }
}

impl eframe::App for YexApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let minimized = self
            .ctx
            .input(|input| input.viewport().minimized.unwrap_or(false));
        let suspended = minimized || self.background_close;
        self.ui_suspended.store(suspended, AtomicOrdering::Relaxed);
        self.handle_close_request();
        self.poll_fs_messages();
        if suspended {
            return;
        }

        let overlay_before = self.overlay_open();
        self.poll_search_messages();
        self.poll_preview_messages();
        self.poll_integration_messages();
        self.poll_update_messages();
        self.poll_trash_bin_messages();
        self.thumbnails.poll(&self.ctx);
        self.poll_file_watcher();
        self.handle_shortcuts();

        self.show_top_bar(ui);
        self.sync_search();
        self.sync_preview();
        self.show_status_bar(ui);
        self.show_sidebar(ui);
        self.show_preview_panel(ui);
        self.show_central(ui);
        if self.close_confirmation.is_none() {
            self.show_transfer_panel();
            self.show_dialog();
            self.show_settings();
            self.show_update_dialog();
            self.show_properties();
            self.show_defender_result();
            self.show_smb_login();
            self.show_conflict();
            self.show_trash_bin();
        }
        self.show_close_confirmation();
        self.maybe_start_native_drag(frame);
        if overlay_before && !self.overlay_open() {
            self.restore_view_focus();
        }
        self.sync_file_watcher();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.content_bg().to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_session();
    }
}

pub(crate) struct QueuedTransfer {
    pub(crate) id: u64,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) target_dir: PathBuf,
    pub(crate) mode: TransferMode,
    pub(crate) clear_clipboard_on_success: bool,
    pub(crate) clear_native_file_list_on_success: bool,
}

pub(crate) struct OperationState {
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) done: usize,
    pub(crate) total: usize,
    pub(crate) bytes_done: u64,
    pub(crate) bytes_total: u64,
    pub(crate) bytes_per_sec: f64,
    pub(crate) current_file: PathBuf,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) pause: Arc<AtomicBool>,
    pub(crate) started_at: Instant,
    pub(crate) speed_samples: VecDeque<f32>,
    pub(crate) transfer: Option<TransferInfo>,
    pub(crate) clear_clipboard_on_success: bool,
    pub(crate) clear_native_file_list_on_success: bool,
    pub(crate) prune_clipboard_paths: Vec<PathBuf>,
}

pub(crate) struct TransferInfo {
    pub(crate) mode: TransferMode,
}

#[derive(Default)]
pub(crate) struct PreviewState {
    pub(crate) visible: bool,
    pub(crate) requested_path: Option<PathBuf>,
    pub(crate) request_id: u64,
    pub(crate) loading: bool,
    pub(crate) data: Option<PreviewData>,
    pub(crate) texture: Option<egui::TextureHandle>,
    pub(crate) error: Option<String>,
    pub(crate) pending_path: Option<PathBuf>,
    pub(crate) pending_since: Option<Instant>,
}

#[derive(Debug)]
pub(crate) struct Notice {
    pub(crate) text: String,
    pub(crate) is_error: bool,
}

fn initial_directory() -> PathBuf {
    user_home()
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("C:\\"))
}

/// Inicia otra instancia de yex en la carpeta indicada.
pub(crate) fn open_new_window(path: &Path) -> Result<(), String> {
    let exe = env::current_exe()
        .map_err(|err| format!("No se pudo localizar el ejecutable de yex: {err}"))?;
    Command::new(exe)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("No se pudo abrir una ventana nueva: {err}"))
}

fn status_divider(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 12.0), egui::Sense::hover());
    ui.painter().line_segment(
        [
            egui::pos2(rect.center().x, rect.top()),
            egui::pos2(rect.center().x, rect.bottom()),
        ],
        Stroke::new(1.0, color),
    );
}

fn status_transfer_indicator(
    ui: &mut egui::Ui,
    summary: &str,
    progress_text: &str,
    fraction: f32,
    dark_mode: bool,
) -> egui::Response {
    let summary_galley = ui.painter().layout_no_wrap(
        summary.to_owned(),
        egui::FontId::proportional(12.0),
        ui.visuals().strong_text_color(),
    );
    let progress_galley = ui.painter().layout_no_wrap(
        progress_text.to_owned(),
        egui::FontId::monospace(11.0),
        ui.visuals().strong_text_color(),
    );

    let bar_width = (progress_galley.size().x + 20.0).max(138.0);
    let bar_height = 16.0;
    let gap = 8.0;
    let pad_x = 7.0;
    let total_width = pad_x + bar_width + gap + summary_galley.size().x + pad_x;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(total_width, 22.0), egui::Sense::click());

    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(5),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }

    let bar_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad_x, rect.center().y - bar_height / 2.0),
        Vec2::new(bar_width, bar_height),
    );
    let track_fill = if dark_mode {
        Color32::from_rgb(38, 43, 52)
    } else {
        Color32::from_rgb(220, 226, 236)
    };
    let accent = Color32::from_rgb(59, 130, 246);
    painter.rect_filled(bar_rect, egui::CornerRadius::same(4), track_fill);
    let filled_width = bar_rect.width() * fraction.clamp(0.0, 1.0);
    if filled_width > 0.5 {
        painter.rect_filled(
            egui::Rect::from_min_size(bar_rect.min, Vec2::new(filled_width, bar_rect.height())),
            egui::CornerRadius::same(4),
            if dark_mode {
                Color32::from_rgb(37, 99, 235)
            } else {
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 145)
            },
        );
    }
    painter.rect_stroke(
        bar_rect,
        egui::CornerRadius::same(4),
        Stroke::new(1.0, border_color(dark_mode)),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        egui::pos2(
            bar_rect.center().x - progress_galley.size().x / 2.0,
            bar_rect.center().y - progress_galley.size().y / 2.0,
        ),
        progress_galley,
        ui.visuals().strong_text_color(),
    );

    let label_x = bar_rect.right() + gap;
    painter.galley(
        egui::pos2(label_x, rect.center().y - summary_galley.size().y / 2.0),
        summary_galley,
        if response.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        },
    );

    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("{summary}: {progress_text}"),
        )
    });
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Mostrar u ocultar el panel de transferencias")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_ops::EntryInfo;
    use crate::ui::views::{
        display_file_name, empty_integrations_visible, entry_integrations_visible,
        marquee_selection,
    };
    use crate::util::paths_as_text;

    pub(crate) fn test_entry(name: &str, is_dir: bool) -> EntryInfo {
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
    pub(crate) fn integration_menu_visibility_respects_type_and_actions() {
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
    pub(crate) fn clipboard_events_map_to_file_actions() {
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
    pub(crate) fn paths_helper_uses_windows_case_insensitive_comparison() {
        assert!(same_path(
            Path::new(r"C:\Users\Demo\Carpeta\"),
            Path::new(r"c:\users\demo\carpeta")
        ));
        assert!(!same_path(Path::new(r"C:\A"), Path::new(r"C:\B")));

        let text = paths_as_text(&[PathBuf::from(r"C:\A"), PathBuf::from(r"C:\B")]);
        assert_eq!(text, "C:\\A\r\nC:\\B");
    }

    #[test]
    pub(crate) fn known_extensions_hide_only_for_files() {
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
    pub(crate) fn empty_click_and_marquee_drag_update_selection() {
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
    pub(crate) fn marquee_selects_intersecting_items() {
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
    pub(crate) fn pinned_keys_are_case_insensitive() {
        assert_eq!(
            pinned_key(Path::new(r"C:\Users\Demo\Carpeta\")),
            pinned_key(Path::new(r"c:\users\demo\carpeta"))
        );
    }

    #[test]
    pub(crate) fn search_results_can_be_selected_for_preview() {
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
