use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Key, Layout, Margin, Modifiers, RichText, Stroke, Vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::archive::{self, ArchiveMessage};
use crate::bulk_rename::BulkRenameSource;
use crate::config::{Config, IntegrationEntry, ThemeMode, ViewMode};
use crate::fs_ops::{
    self, AddressResolution, CachedDriveMeta, ConflictChoice, ConflictResponse, DriveInfo,
    FsMessage, OperationOutcome, TransferMode, TransferRequest, VisibilityOptions,
};
use crate::i18n::Lang;
use crate::integrations::{
    self, AvailableIntegrations, DetectedIntegrations, IntegrationAction, IntegrationMessage,
};
use crate::native_clipboard;
use crate::native_dnd;
use crate::network;
use crate::palette::{PaletteAction, PaletteCategory, PaletteEntry};
use crate::preview::{self, PreviewContent, PreviewData, PreviewMessage};
use crate::recent::{self, RecentHistory};
use crate::search::{self, SearchMessage, SearchTask};
use crate::shell;
use crate::state::clipboard::{ClipboardShortcut, FileClipboard, clipboard_shortcut_from_events};
use crate::state::tab::{
    ArchiveAction, ContextAction, NavDirection, NavMode, SearchState, SortColumn, Tab, TabAction,
    TabLocation, TrashAction,
};
use crate::taskbar::TransferTelemetry;
use crate::thumbnails::ThumbnailCache;
use crate::trash_bin::{self, TrashBinMessage, TrashSize};
use crate::ui::modals::{
    BulkRenameState, CloseConfirmationState, ConflictState, DefenderResultState, Dialog,
    ExtractArchiveState, PaletteState, PropertiesState, SettingsSection, Sha256State,
    SmbLoginState,
};
use crate::ui::sidebar::{QuickLink, default_quick_links, favorites_from_config};
use crate::ui::theme::{
    apply_theme, border_color, content_bg, detect_system_dark, effective_dark, surface_base,
};
use crate::ui::toolbar::ToolbarAction;
use crate::ui::views::{NativeDragCandidate, pinned_key};
use crate::undo::{self, CreateEntry, UndoAction, UndoDirection, UndoHistory};
use crate::updater::{self, UpdateInfo, UpdateMessage, UpdateStatus};
use crate::util::{format_modified, format_size, path_is_within, same_path, user_home};
use crate::watcher::FileWatcher;
use crate::win_frame::{self, TitlebarHitTest};

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(200);
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(180);
const DEBOUNCE_REPAINT: Duration = Duration::from_millis(50);

pub struct YexApp {
    home_dir: PathBuf,
    #[cfg(feature = "hidden-qa")]
    qa_snapshot: Option<isize>,
    pub(crate) ctx: egui::Context,
    pub(crate) config: Config,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active_tab: usize,
    pub(crate) next_tab_id: u64,
    pub(crate) next_request_id: u64,
    pub(crate) fs_tx: Sender<FsMessage>,
    pub(crate) fs_rx: Receiver<FsMessage>,
    pub(crate) drives: Vec<DriveInfo>,
    pub(crate) remote_drives: HashSet<char>,
    pub(crate) drives_loading: bool,
    pub(crate) drives_generation: u64,
    pub(crate) drives_refresh_in_flight: HashSet<char>,
    pub(crate) file_watcher: Option<FileWatcher>,
    pub(crate) network_poll_last: Option<Instant>,
    pub(crate) native_paste_down: bool,
    pub(crate) native_drag_active: bool,
    pub(crate) drop_target_state: Arc<Mutex<native_dnd::DropTargetState>>,
    _drop_target_guard: Option<native_dnd::NativeDropTargetGuard>,
    deferred_startup_done: bool,
    startup_initial_tab_id: Option<u64>,
    startup_profiler: StartupProfiler,
    pub(crate) native_drag_candidate: Option<NativeDragCandidate>,
    pub(crate) pending_native_drag: Option<Vec<PathBuf>>,
    pub(crate) resync_pointer_release: bool,
    pub(crate) dnd_hover_snapshot: native_dnd::DragHoverSnapshot,
    pub(crate) dragging_tab: Option<usize>,
    pub(crate) tab_drag_delta: f32,
    pub(crate) quick_links: Vec<QuickLink>,
    pub(crate) favorites: Vec<QuickLink>,
    pub(crate) notice: Option<Notice>,
    pub(crate) dark_mode: bool,
    pub(crate) system_dark: bool,
    pub(crate) system_lang: Lang,
    pub(crate) lang: Lang,
    pub(crate) settings_open: bool,
    pub(crate) settings_section: SettingsSection,
    pub(crate) default_explorer_enabled: bool,
    pub(crate) default_explorer_busy: bool,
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
    pub(crate) titlebar_hit_test: Option<Arc<TitlebarHitTest>>,
    pub(crate) app_icon: Option<egui::TextureHandle>,
    pub(crate) background_close: bool,
    pub(crate) close_when_operation_ends: bool,
    pub(crate) transfer_active: Vec<OperationState>,
    pub(crate) transfer_queue: VecDeque<QueuedTransfer>,
    pub(crate) transfer_panel_minimized: bool,
    pub(crate) undo_history: UndoHistory,
    pub(crate) undo_in_progress: bool,
    pub(crate) restore_pending: bool,
    pub(crate) update_tx: Sender<UpdateMessage>,
    pub(crate) update_rx: Receiver<UpdateMessage>,
    pub(crate) update_status: UpdateStatus,
    pub(crate) update_info: Option<UpdateInfo>,
    pub(crate) update_dialog_open: bool,
    pub(crate) update_close_allowed: bool,
    pub(crate) trash_busy: bool,
    pub(crate) trash_bin_tx: Sender<TrashBinMessage>,
    pub(crate) trash_bin_rx: Receiver<TrashBinMessage>,
    pub(crate) archive_busy: bool,
    pub(crate) archive_tx: Sender<ArchiveMessage>,
    pub(crate) archive_rx: Receiver<ArchiveMessage>,
    pub(crate) bulk_rename: Option<BulkRenameState>,
    pub(crate) extract_archive: Option<ExtractArchiveState>,
    pub(crate) palette: Option<PaletteState>,
    pub(crate) recent_history: RecentHistory,
    pub(crate) cached_wt_exe: Option<PathBuf>,
    pub(crate) cached_gdrive_roots: Vec<PathBuf>,
    pub(crate) transfer_registry: Arc<Mutex<Vec<Arc<TransferTelemetry>>>>,
    pub(crate) taskbar_monitor_running: Arc<AtomicBool>,
    pub(crate) transfers_in_flight: Arc<AtomicUsize>,
    pub(crate) batch_total: Arc<AtomicUsize>,
    pub(crate) batch_failures: Arc<AtomicUsize>,
    pub(crate) ui_suspended: Arc<AtomicBool>,
}

pub(crate) struct Startup {
    config: Config,
    quick_links: Vec<QuickLink>,
    home_dir: PathBuf,
    system_dark: bool,
    system_lang: Lang,
}

impl Startup {
    pub(crate) fn load(profiler: &mut StartupProfiler) -> Self {
        let config = {
            let _span = StartupSpan::start("config_load", "Startup::load");
            Config::load()
        };
        profiler.mark_config_load();

        let quick_links = {
            let _span = StartupSpan::start("quick_links", "Startup::load");
            default_quick_links()
        };
        profiler.mark_quick_links();

        let home_dir = {
            let _span = StartupSpan::start("home_dir", "Startup::load");
            user_home()
                .or_else(|| env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from(r"C:\"))
        };

        let system_dark = {
            let _span = StartupSpan::start("system_dark", "Startup::load");
            detect_system_dark()
        };
        profiler.mark_theme_detect();

        let system_lang = {
            let _span = StartupSpan::start("system_lang", "Startup::load");
            Lang::detect_system()
        };
        profiler.mark_lang_detect();

        Self {
            config,
            quick_links,
            home_dir,
            system_dark,
            system_lang,
        }
    }
}

const SLOW_OP_THRESHOLD_MS: f64 = 5.0;
const MAX_SLOW_OPS: usize = 128;

static TRACE_ACTIVE: AtomicBool = AtomicBool::new(false);
static TRACE_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
static SLOW_OPS: std::sync::OnceLock<Mutex<Vec<SlowStartupOp>>> = std::sync::OnceLock::new();

#[derive(Clone, Debug)]
struct SlowStartupOp {
    op: String,
    thread: String,
    target: String,
    started_ms: f64,
    duration_ms: f64,
}

/// Registra una operación del arranque que superó el umbral de 5 ms. Si el
/// trazador no está activo solo realiza una carga atómica `Relaxed` sin
/// reservar memoria ni tocar el mutex.
pub(crate) fn record_slow_op(op: &str, target: &str, started_ms: f64, duration_ms: f64) {
    if !TRACE_ACTIVE.load(AtomicOrdering::Relaxed) {
        return;
    }
    let Some(ops) = SLOW_OPS.get() else {
        return;
    };
    let Ok(mut guard) = ops.lock() else {
        return;
    };
    if guard.len() >= MAX_SLOW_OPS {
        return;
    }
    let thread = std::thread::current()
        .name()
        .map_or_else(|| format!("{:?}", std::thread::current().id()), str::to_owned);
    guard.push(SlowStartupOp {
        op: op.to_owned(),
        thread,
        target: target.to_owned(),
        started_ms: (started_ms * 100.0).round() / 100.0,
        duration_ms: (duration_ms * 100.0).round() / 100.0,
    });
}

fn slow_ops_json() -> serde_json::Value {
    let Some(ops) = SLOW_OPS.get() else {
        return serde_json::Value::Array(Vec::new());
    };
    let Ok(guard) = ops.lock() else {
        return serde_json::Value::Array(Vec::new());
    };
    serde_json::Value::Array(
        guard
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "op": entry.op,
                    "thread": entry.thread,
                    "target": entry.target,
                    "started_ms": entry.started_ms,
                    "duration_ms": entry.duration_ms,
                })
            })
            .collect(),
    )
}

fn enable_trace() {
    let ops = SLOW_OPS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = ops.lock() {
        guard.clear();
    }
    let _ = TRACE_START.set(Instant::now());
    TRACE_ACTIVE.store(true, AtomicOrdering::Relaxed);
}

/// Medición RAII que registra la operación en el trazador global si tarda más
/// de 5 ms. Cuando el trazador está desactivado no asigna memoria ni hace E/S.
pub(crate) struct StartupSpan {
    inner: Option<StartupSpanInner>,
}

struct StartupSpanInner {
    op: &'static str,
    target: String,
    started: Instant,
    started_ms: f64,
}

impl StartupSpan {
    pub(crate) fn start(op: &'static str, target: &'static str) -> Self {
        if !TRACE_ACTIVE.load(AtomicOrdering::Relaxed) {
            return Self { inner: None };
        }
        Self::active(op, target.to_owned())
    }

    pub(crate) fn start_with(op: &'static str, target: impl FnOnce() -> String) -> Self {
        if !TRACE_ACTIVE.load(AtomicOrdering::Relaxed) {
            return Self { inner: None };
        }
        Self::active(op, target())
    }

    fn active(op: &'static str, target: String) -> Self {
        let started = Instant::now();
        let started_ms = TRACE_START
            .get()
            .map_or(0.0, |origin| started.duration_since(*origin).as_secs_f64() * 1000.0);
        Self {
            inner: Some(StartupSpanInner {
                op,
                target,
                started,
                started_ms,
            }),
        }
    }
}

impl Drop for StartupSpan {
    fn drop(&mut self) {
        let Some(inner) = self.inner.take() else {
            return;
        };
        let duration_ms = inner.started.elapsed().as_secs_f64() * 1000.0;
        if duration_ms > SLOW_OP_THRESHOLD_MS {
            record_slow_op(inner.op, &inner.target, inner.started_ms, duration_ms);
        }
    }
}

/// Trazador ligero del arranque en frío. Solo se activa cuando
/// `YEX_STARTUP_PROFILE_PATH` está definida; si no, todas las marcas son no-op
/// y no se reserva memoria ni se realiza E/S en el hilo de UI.
pub(crate) struct StartupProfiler {
    state: Option<StartupProfileState>,
}

struct StartupProfileState {
    started: Instant,
    path: PathBuf,
    fonts_loaded_ms: Option<f64>,
    startup_load_ms: Option<f64>,
    config_load_ms: Option<f64>,
    quick_links_ms: Option<f64>,
    theme_detect_ms: Option<f64>,
    lang_detect_ms: Option<f64>,
    app_new_done_ms: Option<f64>,
    deferred_startup_ms: Option<f64>,
    drives_loaded_ms: Option<f64>,
    first_frame_ms: Option<f64>,
    first_dir_loaded_ms: Option<f64>,
    written: bool,
    drives_update_written: bool,
}

impl StartupProfiler {
    pub(crate) fn from_env() -> Self {
        let path = env::var_os("YEX_STARTUP_PROFILE_PATH").filter(|path| !path.is_empty());
        if path.is_some() {
            enable_trace();
        }
        let state = path.map(|path| StartupProfileState {
            started: Instant::now(),
            path: PathBuf::from(path),
            fonts_loaded_ms: None,
            startup_load_ms: None,
            config_load_ms: None,
            quick_links_ms: None,
            theme_detect_ms: None,
            lang_detect_ms: None,
            app_new_done_ms: None,
            deferred_startup_ms: None,
            drives_loaded_ms: None,
            first_frame_ms: None,
            first_dir_loaded_ms: None,
            written: false,
            drives_update_written: false,
        });
        Self { state }
    }

    #[cfg(test)]
    pub(crate) fn disabled() -> Self {
        Self { state: None }
    }

    pub(crate) fn mark_fonts_loaded(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.fonts_loaded_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_startup_load(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.startup_load_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_config_load(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.config_load_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_quick_links(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.quick_links_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_theme_detect(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.theme_detect_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_lang_detect(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.lang_detect_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_app_new_done(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.app_new_done_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_deferred_startup(&mut self) {
        if let Some(state) = self.state.as_mut() {
            let elapsed = state.elapsed_ms();
            state.deferred_startup_ms = Some(elapsed);
        }
    }

    pub(crate) fn mark_drives_loaded(&mut self) {
        if let Some(state) = self.state.as_mut() {
            if state.drives_loaded_ms.is_some() {
                return;
            }
            let elapsed = state.elapsed_ms();
            state.drives_loaded_ms = Some(elapsed);
            if state.written {
                if !state.drives_update_written {
                    state.drives_update_written = true;
                    state.spawn_write();
                }
            } else {
                state.maybe_write();
            }
        }
    }

    pub(crate) fn mark_first_frame(&mut self) {
        if let Some(state) = self.state.as_mut() {
            if state.first_frame_ms.is_some() {
                return;
            }
            let elapsed = state.elapsed_ms();
            state.first_frame_ms = Some(elapsed);
            state.maybe_write();
        }
    }

    pub(crate) fn mark_first_dir_loaded(&mut self) {
        if let Some(state) = self.state.as_mut() {
            if state.first_dir_loaded_ms.is_some() {
                return;
            }
            let elapsed = state.elapsed_ms();
            state.first_dir_loaded_ms = Some(elapsed);
            state.maybe_write();
        }
    }
}

impl StartupProfileState {
    fn elapsed_ms(&self) -> f64 {
        (self.started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0
    }

    fn payload(&self) -> String {
        serde_json::json!({
            "pid": std::process::id(),
            "fonts_loaded_ms": self.fonts_loaded_ms,
            "startup_load_ms": self.startup_load_ms,
            "config_load_ms": self.config_load_ms,
            "quick_links_ms": self.quick_links_ms,
            "theme_detect_ms": self.theme_detect_ms,
            "lang_detect_ms": self.lang_detect_ms,
            "app_new_done_ms": self.app_new_done_ms,
            "deferred_startup_ms": self.deferred_startup_ms,
            "drives_loaded_ms": self.drives_loaded_ms,
            "first_frame_ms": self.first_frame_ms,
            "first_dir_loaded_ms": self.first_dir_loaded_ms,
            "slow_ops": slow_ops_json(),
        })
        .to_string()
    }

    fn maybe_write(&mut self) {
        if self.written {
            return;
        }
        let (Some(_), Some(_)) = (self.first_frame_ms, self.first_dir_loaded_ms) else {
            return;
        };
        self.written = true;
        self.spawn_write();
    }

    fn spawn_write(&self) {
        let Some(sender) = profile_writer_sender() else {
            return;
        };
        let _ = sender.send(ProfileWrite {
            path: self.path.clone(),
            payload: self.payload(),
        });
    }
}

struct ProfileWrite {
    path: PathBuf,
    payload: String,
}

static PROFILE_WRITER: std::sync::OnceLock<Option<Sender<ProfileWrite>>> =
    std::sync::OnceLock::new();

fn profile_writer_sender() -> Option<&'static Sender<ProfileWrite>> {
    PROFILE_WRITER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<ProfileWrite>();
            std::thread::Builder::new()
                .name("yex-startup-profile".to_owned())
                .spawn(move || {
                    while let Ok(write) = receiver.recv() {
                        if let Err(error) = write_profile_atomic(&write.path, &write.payload) {
                            eprintln!(
                                "yex: no se pudo escribir el perfil de arranque en {}: {error}",
                                write.path.display()
                            );
                        }
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()
}

fn write_profile_atomic(path: &Path, payload: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut temp_os = path.as_os_str().to_os_string();
    temp_os.push(".tmp");
    let temp = PathBuf::from(temp_os);
    std::fs::write(&temp, payload)?;
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

fn address_filter_hides_path(tab: &Tab, path: &Path) -> bool {
    if tab.filter.is_empty() {
        return false;
    }
    let Some(entry) = tab.entries.iter().find(|entry| same_path(&entry.path, path)) else {
        return false;
    };
    if let Some(glob) = &tab.filter_glob {
        !glob.is_match(&entry.name)
    } else {
        !entry.name_lower.contains(&tab.filter_lower)
    }
}

pub(crate) fn file_undo_redo_allowed(
    text_focus: bool,
    popup_open: bool,
    path_edit_mode: bool,
    focus_path_input: bool,
    filter_focus_input: bool,
    overlay_open: bool,
) -> bool {
    !text_focus
        && !popup_open
        && !path_edit_mode
        && !focus_path_input
        && !filter_focus_input
        && !overlay_open
}

impl YexApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_path: Option<PathBuf>,
        initial_select: Option<PathBuf>,
        system_fonts: crate::ui::fonts::SystemFonts,
        startup: Startup,
        startup_profiler: StartupProfiler,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        // Desactiva el zoom global de interfaz de egui (Ctrl+ / Ctrl-) para usarlo
        // en el cambio de escala de los 5 modos de vista de archivos.
        ctx.options_mut(|options| {
            options.zoom_with_keyboard = false;
        });
        crate::ui::fonts::install(&ctx, system_fonts);
        let file_watcher = FileWatcher::new(&ctx).ok();
        let Startup { config, quick_links, home_dir, system_dark, system_lang } = startup;
        let restore_session = initial_path.is_none()
            && config.restore_session
            && !config.last_session_tabs.is_empty();
        let session_tabs = config.last_session_tabs.clone();
        let dark_mode = effective_dark(config.theme, system_dark);
        let lang = Lang::resolve(config.language, system_lang);
        apply_theme(&ctx, dark_mode);

        let (fs_tx, fs_rx) = mpsc::channel();
        let (search_tx, search_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();
        let (integration_tx, integration_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel();
        let (trash_bin_tx, trash_bin_rx) = mpsc::channel();
        let (archive_tx, archive_rx) = mpsc::channel();
        let favorites = favorites_from_config(&config);
        let hwnd = cc
            .window_handle()
            .ok()
            .and_then(|handle| match handle.as_raw() {
                RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
                _ => None,
            });

        let hwnd_raw = hwnd.unwrap_or(0);
        let titlebar_hit_test = win_frame::install(#[cfg(feature = "hidden-qa")] &ctx, hwnd_raw, dark_mode);
        let app_icon = load_app_icon_texture(&ctx);
        let drop_target_state = Arc::new(Mutex::new(native_dnd::DropTargetState::new()));
        let drop_target_guard = native_dnd::install_drop_target(
            hwnd_raw,
            ctx.clone(),
            Arc::clone(&drop_target_state),
        );

        let mut app = Self {
            #[cfg(feature = "hidden-qa")]
            qa_snapshot: None,
            ctx,
            config,
            tabs: Vec::new(),
            active_tab: 0,
            next_tab_id: 1,
            next_request_id: 1,
            fs_tx,
            fs_rx,
            drives: Vec::new(),
            remote_drives: HashSet::new(),
            drives_loading: false,
            drives_generation: 0,
            drives_refresh_in_flight: HashSet::new(),
            file_watcher,
            network_poll_last: None,
            native_paste_down: false,
            native_drag_active: false,
            drop_target_state,
            _drop_target_guard: drop_target_guard,
            deferred_startup_done: false,
            startup_initial_tab_id: None,
            startup_profiler,
            native_drag_candidate: None,
            pending_native_drag: None,
            resync_pointer_release: false,
            dnd_hover_snapshot: native_dnd::DragHoverSnapshot::default(),
            dragging_tab: None,
            tab_drag_delta: 0.0,
            quick_links,
            home_dir,
            favorites,
            notice: None,
            dark_mode,
            system_dark,
            system_lang,
            lang,
            settings_open: false,
            settings_section: SettingsSection::default(),
            default_explorer_enabled: false,
            default_explorer_busy: false,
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
            window_hwnd: hwnd_raw,
            titlebar_hit_test,
            app_icon,
            background_close: false,
            close_when_operation_ends: false,
            transfer_active: Vec::new(),
            transfer_queue: VecDeque::new(),
            transfer_panel_minimized: false,
            undo_history: UndoHistory::new(),
            undo_in_progress: false,
            restore_pending: restore_session,
            update_tx,
            update_rx,
            update_status: UpdateStatus::Idle,
            update_info: None,
            update_dialog_open: false,
            update_close_allowed: false,
            trash_busy: false,
            trash_bin_tx,
            trash_bin_rx,
            archive_busy: false,
            archive_tx,
            archive_rx,
            bulk_rename: None,
            extract_archive: None,
            palette: None,
            recent_history: RecentHistory::default(),
            cached_wt_exe: None,
            cached_gdrive_roots: Vec::new(),
            transfer_registry: Arc::new(Mutex::new(Vec::new())),
            taskbar_monitor_running: Arc::new(AtomicBool::new(false)),
            transfers_in_flight: Arc::new(AtomicUsize::new(0)),
            batch_total: Arc::new(AtomicUsize::new(0)),
            batch_failures: Arc::new(AtomicUsize::new(0)),
            ui_suspended: Arc::new(AtomicBool::new(false)),
        };

        let initial = initial_path.unwrap_or_else(|| app.home_dir.clone());
        app.open_new_tab(initial);
        app.startup_initial_tab_id = app.tabs.first().map(|tab| tab.id);
        if let Some(select) = initial_select
            && let Some(tab) = app.tabs.first_mut()
        {
            tab.pending_select = Some(select);
        }
        if restore_session {
            fs_ops::spawn_filter_session_tabs(app.ctx.clone(), app.fs_tx.clone(), session_tabs);
        }
        #[cfg(feature = "hidden-qa")]
        if let Some(config) = crate::hidden_qa::config_path() {
            // El harness hidden-qa conserva su arranque original: carga reciente,
            // unidades y unidades/integraciones demo antes de retornar.
            if app.config.persist_recent {
                recent::spawn_load_recent(
                    app.ctx.clone(),
                    app.fs_tx.clone(),
                    app.config.recent_retention,
                );
            }
            app.request_drives();
            let missing = config.with_file_name("qa-only-missing-integrations");
            app.available_integrations = AvailableIntegrations {
                seven_zip_fm: Some(missing.join("7zFM.exe")),
                seven_zip_g: Some(missing.join("7zG.exe")),
                vlc: Some(missing.join("vlc.exe")),
                vscode: Some(missing.join("Code.exe")),
                notepad_plus_plus: Some(missing.join("notepad++.exe")),
                notepad_fallback: None,
                windows_defender: Some(missing.join("MpCmdRun.exe")),
                terminal: true,
                use_windows_terminal: false,
                windows_terminal: None,
                google_drive_roots: Vec::new(),
                custom: Vec::new(),
            };
            app.deferred_startup_done = true;
            app.startup_profiler.mark_app_new_done();
            return app;
        }
        // Los trabajos pesados (unidades, integraciones, pins, actualizaciones y
        // recientes) se lanzan al terminar el primer frame para no competir con la
        // creación de ventana, el primer frame ni el primer listado de carpeta.
        app.startup_profiler.mark_app_new_done();
        app
    }

    fn run_deferred_startup(&mut self) {
        if self.config.persist_recent {
            recent::spawn_load_recent(
                self.ctx.clone(),
                self.fs_tx.clone(),
                self.config.recent_retention,
            );
        }
        self.request_drives();
        self.refresh_available_integrations();
        self.start_integration_detection(false);
        self.import_windows_pins(true);
        if self.config.auto_check_updates && !updater::is_packaged_msix() {
            self.start_update_check(true);
        }
        self.startup_profiler.mark_deferred_startup();
    }

    pub(crate) fn active(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    pub(crate) fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    pub(crate) fn open_new_tab(&mut self, path: PathBuf) {
        self.open_new_tab_location(TabLocation::Path(path));
    }

    pub(crate) fn open_new_tab_location(&mut self, location: TabLocation) {
        let tab_id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.wrapping_add(1);

        self.tabs.push(Tab::new_location(tab_id, location.clone()));
        if let Some(tab) = self.tabs.last_mut() {
            tab.folders_first = self.config.folders_first;
        }
        self.active_tab = self.tabs.len() - 1;
        let tab_index = self.active_tab;
        self.load_tab_location(tab_index, location, false);
    }

    pub(crate) fn new_tab(&mut self) {
        let path = self
            .tabs
            .get(self.active_tab)
            .and_then(|tab| tab.current_dir().map(Path::to_path_buf))
            .unwrap_or_else(|| self.home_dir.clone());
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
        let old_active = self.active_tab;

        if let Some(tab) = self.tabs.get_mut(index) {
            tab.cancel_search();
            tab.clear_archive_memory();
        }
        self.tabs.remove(index);

        if old_active > index {
            self.active_tab = old_active - 1;
        } else if closing_active {
            self.active_tab = index.min(self.tabs.len() - 1);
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

        self.active_tab = 0;
    }

    pub(crate) fn cycle_tab(&mut self, forward: bool) {
        if self.tabs.len() <= 1 {
            return;
        }

        let len = self.tabs.len();
        let delta = if forward { 1 } else { -1 };
        self.active_tab = (self.active_tab as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub(crate) fn reload_tab(&mut self, tab_index: usize) {
        let Some(location) = self.tabs.get(tab_index).map(|tab| tab.location.clone()) else {
            return;
        };
        self.load_tab_location(tab_index, location, false);
    }

    pub(crate) fn navigate_tab(&mut self, tab_index: usize, path: PathBuf) {
        self.load_tab_location(tab_index, TabLocation::Path(path), true);
    }

    pub(crate) fn load_tab(&mut self, tab_index: usize, path: PathBuf, push_history: bool) {
        self.load_tab_location(tab_index, TabLocation::Path(path), push_history);
    }

    /// Inicia una carga en segundo plano. Las respuestas antiguas se descartan
    /// comparando el id de petición guardado en la pestaña.
    pub(crate) fn load_tab_location(
        &mut self,
        tab_index: usize,
        location: TabLocation,
        push_history: bool,
    ) {
        if tab_index >= self.tabs.len() {
            return;
        }
        if tab_index == self.active_tab {
            self.thumbnails.cancel_pending();
        }

        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);

        let tab_id = self.tabs[tab_index].id;
        let mut reused_archive = false;

        {
            let tab = &mut self.tabs[tab_index];
            tab.record_navigation(&location, push_history);

            let same_archive_file = match (&location, &tab.archive_index) {
                (TabLocation::Archive { archive_path, .. }, Some(index)) => {
                    same_path(&index.archive_path, archive_path)
                }
                _ => false,
            };
            if !same_archive_file {
                tab.clear_archive_memory();
            }

            tab.location = location.clone();
            tab.path_input = location.display_input();
            tab.path_edit_mode = false;
            tab.path_select_all = false;
            tab.focus_path_input = false;
            tab.filter_focus_input = false;
            tab.filter_select_all = false;
            tab.type_ahead.clear();
            tab.type_ahead_at = None;
            tab.pending_select = None;
            tab.pending_select_many.clear();
            tab.entries.clear();
            tab.trash_entries.clear();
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
            tab.scroll_to_top = true;
            tab.last_scroll_offset = Vec2::ZERO;
            tab.marquee = None;
            tab.cancel_search();
            tab.search = SearchState::default();

            tab.pending_request = None;
            tab.pending_address_request = None;
            tab.pending_preserve_state = false;
            if let TabLocation::Archive { inner_path, .. } = &location
                && same_archive_file
            {
                tab.loading = false;
                tab.refresh_archive_directory(inner_path);
                reused_archive = true;
            } else {
                tab.pending_request = Some(request_id);
            }
        }

        self.notice = None;
        if reused_archive {
            return;
        }
        match location {
            TabLocation::Path(path) => {
                self.record_recent_dir(&path);
                if let Some(letter) = network::drive_letter(&path)
                    && self.drives.iter().any(|drive| {
                        network::drive_letter(&drive.path) == Some(letter)
                            && (drive.sleeping || (!drive.remote && drive.total_space == 0))
                    })
                    && self.drives_refresh_in_flight.insert(letter)
                {
                    fs_ops::spawn_refresh_single_drive(
                        self.ctx.clone(),
                        self.fs_tx.clone(),
                        self.drives_generation,
                        letter,
                    );
                }
                fs_ops::spawn_load_dir(
                    self.ctx.clone(),
                    self.fs_tx.clone(),
                    tab_id,
                    request_id,
                    path,
                    self.visibility_options(),
                );
            }
            TabLocation::RecycleBin => {
                trash_bin::spawn_list(
                    self.ctx.clone(),
                    self.trash_bin_tx.clone(),
                    tab_id,
                    request_id,
                );
            }
            TabLocation::Archive { archive_path, .. } => {
                archive::spawn_load_index(
                    self.ctx.clone(),
                    self.archive_tx.clone(),
                    tab_id,
                    request_id,
                    archive_path,
                );
            }
        }
    }

    pub(crate) fn navigate_active(&mut self, path: PathBuf) {
        self.load_tab_location(self.active_tab, TabLocation::Path(path), true);
    }

    pub(crate) fn navigate_active_location(&mut self, location: TabLocation) {
        self.load_tab_location(self.active_tab, location, true);
    }

    pub(crate) fn reload_active(&mut self) {
        let location = self.active().location.clone();
        self.load_tab_location(self.active_tab, location, false);
    }

    pub(crate) fn reload_recycle_bin_tabs(&mut self) {
        let indices: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| tab.is_recycle_bin().then_some(index))
            .collect();
        for index in indices {
            self.load_tab_location(index, TabLocation::RecycleBin, false);
        }
    }

    pub(crate) fn go_back(&mut self) {
        let Some(location) = self.active_mut().step_back() else {
            return;
        };
        self.load_tab_location(self.active_tab, location, false);
    }

    pub(crate) fn go_forward(&mut self) {
        let Some(location) = self.active_mut().step_forward() else {
            return;
        };
        self.load_tab_location(self.active_tab, location, false);
    }

    pub(crate) fn go_up(&mut self) {
        let active_tab = self.active_tab;
        match self.tabs[active_tab].location.clone() {
            TabLocation::Path(path) => {
                if let Some(parent) = network::parent_path(&path) {
                    self.navigate_active(parent);
                }
            }
            TabLocation::RecycleBin => {}
            TabLocation::Archive {
                archive_path,
                inner_path,
            } => {
                if let Some(parent_inner) = archive::parent_inner_path(&inner_path) {
                    self.load_tab_location(
                        active_tab,
                        TabLocation::Archive {
                            archive_path,
                            inner_path: parent_inner,
                        },
                        true,
                    );
                } else if let Some(parent_dir) = network::parent_path(&archive_path) {
                    self.load_tab_location(active_tab, TabLocation::Path(parent_dir), true);
                    self.tabs[active_tab].pending_select = Some(archive_path);
                }
            }
        }
    }

    fn record_recent_dir(&mut self, path: &Path) {
        self.record_recent(path, true);
    }

    pub(crate) fn record_recent(&mut self, path: &Path, is_dir: bool) {
        if !self.config.persist_recent_network
            && network::is_network_path(path, &self.remote_drives)
        {
            return;
        }
        self.recent_history
            .record(path.to_path_buf(), is_dir, recent::now_unix());
    }

    pub(crate) fn clear_recent_history(&mut self) {
        self.recent_history.clear();
        recent::save_recent_async(self.recent_history.clone(), self.config.recent_retention);
        self.set_notice(self.lang.strings().notice_recent_cleared, false);
    }

    pub(crate) fn poll_archive_messages(&mut self) {
        while let Ok(message) = self.archive_rx.try_recv() {
            match message {
                ArchiveMessage::IndexLoaded {
                    tab_id,
                    request_id,
                    archive_path,
                    result,
                } => {
                    let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                        continue;
                    };
                    if tab.pending_request != Some(request_id) {
                        continue;
                    }
                    let inner_path = match &tab.location {
                        TabLocation::Archive {
                            archive_path: current_arch,
                            inner_path,
                        } if same_path(current_arch, &archive_path) => inner_path.clone(),
                        _ => continue,
                    };
                    tab.pending_request = None;
                    tab.loading = false;
                    match result {
                        Ok(index) => {
                            tab.error = None;
                            tab.set_archive_index(index, &inner_path);
                        }
                        Err(error) => {
                            tab.clear_archive_memory();
                            tab.order.clear();
                            tab.visible.clear();
                            tab.selected.clear();
                            tab.anchor = None;
                            tab.error = Some(error);
                        }
                    }
                }
                ArchiveMessage::Extracted {
                    target_dir,
                    count,
                    error,
                } => {
                    self.archive_busy = false;
                    if let Some(err) = error {
                        self.set_error(err);
                    } else {
                        self.set_notice(self.lang.archive_extracted_summary(count), false);
                        self.refresh_tabs_for_dirs(&[target_dir]);
                    }
                }
                ArchiveMessage::Opened { error } => {
                    if let Some(err) = error {
                        self.set_error(err);
                    }
                }
                ArchiveMessage::Copied { count, error } => {
                    self.archive_busy = false;
                    if let Some(err) = error {
                        self.set_error(err);
                    } else {
                        self.set_notice(self.lang.count_elements(count), false);
                    }
                }
            }
        }
    }

    pub(crate) fn poll_trash_bin_messages(&mut self) {
        let mut reload_trash = false;
        while let Ok(message) = self.trash_bin_rx.try_recv() {
            match message {
                TrashBinMessage::Loaded {
                    tab_id,
                    request_id,
                    result,
                } => {
                    let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                        continue;
                    };
                    if tab.pending_request != Some(request_id) || !tab.is_recycle_bin() {
                        continue;
                    }
                    tab.pending_request = None;
                    tab.loading = false;
                    match result {
                        Ok(entries) => {
                            tab.error = None;
                            tab.set_trash_entries(entries);
                        }
                        Err(error) => {
                            tab.trash_entries.clear();
                            tab.order.clear();
                            tab.visible.clear();
                            tab.selected.clear();
                            tab.anchor = None;
                            tab.error = Some(error);
                        }
                    }
                }
                TrashBinMessage::ActionFinished {
                    summary,
                    result,
                    restored_dirs,
                } => {
                    self.trash_busy = false;
                    match result {
                        Ok(()) => {
                            if !summary.is_empty() {
                                self.set_notice(summary, false);
                            }
                            reload_trash = true;
                            if !restored_dirs.is_empty() {
                                self.refresh_tabs_for_dirs(&restored_dirs);
                            }
                        }
                        Err(error) => {
                            self.set_error(error);
                        }
                    }
                }
            }
        }
        if reload_trash {
            self.reload_recycle_bin_tabs();
        }
    }

    pub(crate) fn execute_trash_restore(&mut self, items: Vec<trash::TrashItem>) {
        if self.trash_busy || items.is_empty() {
            return;
        }
        self.trash_busy = true;
        trash_bin::spawn_restore(
            self.ctx.clone(),
            self.trash_bin_tx.clone(),
            items,
            self.lang,
        );
    }

    pub(crate) fn execute_trash_purge(&mut self, items: Vec<trash::TrashItem>) {
        if self.trash_busy || items.is_empty() {
            return;
        }
        self.trash_busy = true;
        trash_bin::spawn_purge(
            self.ctx.clone(),
            self.trash_bin_tx.clone(),
            items,
            self.lang,
        );
    }

    pub(crate) fn execute_trash_empty(&mut self) {
        if self.trash_busy {
            return;
        }
        self.trash_busy = true;
        trash_bin::spawn_empty(self.ctx.clone(), self.trash_bin_tx.clone(), self.lang);
    }

    pub(crate) fn handle_trash_action(&mut self, tab_index: usize, action: TrashAction) {
        match action {
            TrashAction::Restore(items) => self.execute_trash_restore(items),
            TrashAction::ConfirmPurge(items) => {
                if !self.trash_busy && !items.is_empty() {
                    self.dialog = Some(Dialog::ConfirmTrashPurge { items });
                }
            }
            TrashAction::ConfirmEmpty => {
                if !self.trash_busy
                    && let Some(tab) = self.tabs.get(tab_index)
                    && !tab.trash_entries.is_empty()
                {
                    self.dialog = Some(Dialog::ConfirmTrashEmpty {
                        count: tab.trash_entries.len(),
                    });
                }
            }
            TrashAction::CopyOriginalLocations(paths) => self.copy_paths_text(paths),
            TrashAction::Refresh => self.reload_tab(tab_index),
        }
    }

    pub(crate) fn open_entry(&mut self, path: PathBuf, is_dir: bool) {
        if !is_dir {
            self.record_recent(&path, false);
        }
        let index = self.active_tab;
        self.open_entry_in_tab(index, path, is_dir);
    }

    pub(crate) fn request_drives(&mut self) {
        self.request_drives_refresh(false);
    }

    pub(crate) fn request_drives_refresh(&mut self, force_wake: bool) {
        self.drives_generation = self.drives_generation.wrapping_add(1);
        self.drives_loading = self.drives.is_empty();
        self.drives_refresh_in_flight.clear();
        fs_ops::spawn_load_drives(
            self.ctx.clone(),
            self.fs_tx.clone(),
            self.drives_generation,
            force_wake,
        );
    }

    pub(crate) fn import_windows_pins(&mut self, silent: bool) {
        if self.importing_pins {
            return;
        }
        self.importing_pins = true;
        fs_ops::spawn_import_windows_pins(self.ctx.clone(), self.fs_tx.clone(), silent);
    }

    pub(crate) fn poll_fs_messages(&mut self) {
        while let Ok(message) = self.fs_rx.try_recv() {
            match message {
                FsMessage::WindowsPinsImported { result, silent } => {
                    self.importing_pins = false;
                    match result {
                        Ok(paths) => {
                            let standard = crate::shell::standard_quick_access_dirs();
                            let added = crate::shell::merge_windows_pins(
                                &mut self.config.favorites,
                                paths,
                                &standard,
                            );
                            if added > 0 {
                                self.favorites = favorites_from_config(&self.config);
                                self.config.save_async();
                                if !silent {
                                    self.set_notice(self.lang.pins_imported_notice(added), false);
                                }
                            } else if !silent {
                                self.set_notice(self.lang.strings().notice_no_new_pins, false);
                            }
                        }
                        Err(error) => {
                            if !silent {
                                self.set_error(error);
                            } else {
                                eprintln!("yex: sincronización inicial de fijados omitida: {error}");
                            }
                        }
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
                FsMessage::PropertiesSha256 { request_id, result } => {
                    let Some(properties) = &mut self.properties else {
                        continue;
                    };
                    if properties.request_id != request_id {
                        continue;
                    }
                    properties.sha256 = match result {
                        Ok(hash) => Sha256State::Ready(hash),
                        Err(err) => Sha256State::Error(err),
                    };
                }
                FsMessage::RecentLoaded(loaded) => {
                    if self.config.persist_recent {
                        self.recent_history.merge_loaded(
                            loaded,
                            self.config.recent_retention,
                            recent::now_unix(),
                        );
                        if !self.config.persist_recent_network {
                            self.recent_history.retain_local_only(&self.remote_drives);
                        }
                    }
                }
                FsMessage::MultiPropertiesUpdated { request_id, data } => {
                    let Some(properties) = &mut self.properties else {
                        continue;
                    };
                    if properties.request_id != request_id {
                        continue;
                    }

                    properties.loading = !data.finished;
                    properties.error = None;
                    properties.multi = Some(data);
                }
                FsMessage::DirectoryLoaded {
                    tab_id,
                    request_id,
                    result,
                } => {
                    if self.startup_initial_tab_id == Some(tab_id) {
                        self.startup_profiler.mark_first_dir_loaded();
                        self.startup_initial_tab_id = None;
                    }
                    let mut auth_request = None;
                    {
                        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                            continue;
                        };
                        if tab.pending_request != Some(request_id) {
                            continue;
                        }

                        tab.pending_request = None;
                        let preserve_state = std::mem::take(&mut tab.pending_preserve_state);
                        tab.loading = false;
                        match result {
                            Ok(entries) => {
                                tab.error = None;
                                tab.set_entries(entries);
                                if preserve_state {
                                    tab.prune_selection_to_visible();
                                }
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
                FsMessage::AddressResolved {
                    tab_id,
                    request_id,
                    resolution,
                } => {
                    let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
                        continue;
                    };
                    if self.tabs[index].pending_address_request != Some(request_id) {
                        continue;
                    }
                    self.tabs[index].pending_address_request = None;
                    self.apply_address_resolution(index, resolution);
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
                FsMessage::DrivesLoaded { generation, drives } => {
                    if generation != self.drives_generation {
                        continue;
                    }
                    self.drives = drives;
                    self.drives_loading = false;
                    self.remote_drives = self
                        .drives
                        .iter()
                        .filter(|drive| drive.remote)
                        .filter_map(|drive| network::drive_letter(&drive.path))
                        .collect();
                    if !self.config.persist_recent_network {
                        self.recent_history.retain_local_only(&self.remote_drives);
                    }
                    self.thumbnails
                        .set_network_drives(self.remote_drives.clone());
                    if let Some(watcher) = &mut self.file_watcher {
                        watcher.set_network_drives(self.remote_drives.clone());
                    }
                    self.sync_file_watcher();
                    self.startup_profiler.mark_drives_loaded();
                }
                FsMessage::DriveUpdated { generation, drive } => {
                    if generation != self.drives_generation {
                        continue;
                    }
                    if let Some(existing) = self
                        .drives
                        .iter_mut()
                        .find(|existing| same_path(&existing.path, &drive.path))
                    {
                        *existing = drive.clone();
                    } else {
                        self.drives.push(drive.clone());
                        self.drives.sort_by_key(|entry| {
                            network::drive_letter(&entry.path).unwrap_or('Z')
                        });
                    }
                    if let Some(letter) = network::drive_letter(&drive.path) {
                        self.drives_refresh_in_flight.remove(&letter);
                    }
                    if !drive.sleeping && (!drive.label.is_empty() || drive.total_space > 0) {
                        let mut entries = HashMap::new();
                        for entry in &self.drives {
                            if entry.label.is_empty() && entry.total_space == 0 {
                                continue;
                            }
                            if let Some(letter) = network::drive_letter(&entry.path) {
                                entries.insert(
                                    letter,
                                    CachedDriveMeta {
                                        label: entry.label.clone(),
                                        total_space: entry.total_space,
                                        available_space: entry.available_space,
                                    },
                                );
                            }
                        }
                        if !entries.is_empty() {
                            fs_ops::spawn_save_drives_cache(entries);
                        }
                    }
                }
                FsMessage::OpenFinished { error } => {
                    if let Some(error) = error {
                        self.notice = Some(Notice {
                            text: error,
                            is_error: true,
                            kind: NoticeKind::General,
                        });
                    }
                }
                FsMessage::FileCreated { request_id, path, result } => {
                    let matching_dialog = matches!(&self.dialog, Some(Dialog::NewNotepadFile { request_id: Some(current), .. }) if *current == request_id);
                    match result {
                    Ok(()) => {
                        if matching_dialog {
                            self.dialog = None;
                            self.restore_view_focus();
                        }
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        self.set_notice(self.lang.file_created_notice(&name), false);
                        self.record_undo(Some(UndoAction::CreateBatch {
                            entries: vec![CreateEntry {
                                path: path.clone(),
                                is_dir: false,
                            }],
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
                    Err(error) => {
                        let duplicate = error.kind() == std::io::ErrorKind::AlreadyExists;
                        let message = if duplicate {
                            self.lang.strings().bulk_rename_conflict_exists.to_owned()
                        } else {
                            error.to_string()
                        };
                        if matching_dialog && let Some(Dialog::NewNotepadFile {
                            request_id, input, create_error, existing_names_lower, ..
                        }) = &mut self.dialog {
                            *request_id = None;
                            *create_error = Some(message);
                            if duplicate {
                                existing_names_lower.insert(input.trim().to_lowercase());
                            }
                        } else {
                            self.set_error(message);
                        }
                    }
                    }
                }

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
                            if let Some(conflict) = self.conflicts.remove(index) {
                                let _ = conflict.response.send(ConflictResponse {
                                    choice: ConflictChoice::Cancel,
                                    apply_to_all: false,
                                });
                            }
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
                                native_clipboard::spawn_notify_optimized_move_succeeded();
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
                            native_clipboard::spawn_notify_optimized_move_succeeded();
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
                    if operation.title == self.lang.strings().notice_trashing {
                        self.reload_recycle_bin_tabs();
                    }
                    self.record_undo(outcome.undo.clone());
                    self.show_operation_outcome(&outcome);
                }
                FsMessage::UndoFinished { outcome } => {
                    let crate::undo::UndoOutcome {
                        direction,
                        kind,
                        affected_count,
                        action,
                        next_action,
                        focus_paths,
                        refresh_dirs,
                        touches_trash,
                        error,
                        partial_errors,
                        summary,
                    } = outcome;
                    // El resumen legado se conserva en UndoOutcome; el aviso visible usa i18n.
                    let _ = summary;
                    self.undo_in_progress = false;
                    if touches_trash {
                        self.reload_recycle_bin_tabs();
                    }
                    if !focus_paths.is_empty() {
                        let active_dir = self
                            .tabs
                            .get(self.active_tab)
                            .and_then(Tab::current_dir)
                            .map(Path::to_path_buf);
                        if let Some(active_dir) = active_dir {
                            let matching: Vec<PathBuf> = focus_paths
                                .into_iter()
                                .filter(|path| {
                                    path.parent()
                                        .is_some_and(|parent| same_path(parent, &active_dir))
                                })
                                .collect();
                            if !matching.is_empty()
                                && let Some(tab) = self.tabs.get_mut(self.active_tab)
                            {
                                tab.pending_select_many = matching;
                                tab.pending_select = None;
                            }
                        }
                    }
                    self.refresh_tabs_for_dirs(&refresh_dirs);
                    if affected_count == 0 {
                        match direction {
                            UndoDirection::Undo => self.undo_history.push_undo_restored(action),
                            UndoDirection::Redo => self.undo_history.push_redo(action),
                        }
                        if let Some(error) = error {
                            self.set_error(error);
                        }
                    } else {
                        if let Some(next) = next_action {
                            match direction {
                                UndoDirection::Undo => self.undo_history.push_redo(next),
                                UndoDirection::Redo => {
                                    self.undo_history.push_undo_restored(next);
                                }
                            }
                        }
                        let mut text = self.lang.undo_redo_notice(direction, kind, affected_count);
                        if !partial_errors.is_empty() {
                            text.push_str(" · ");
                            text.push_str(&self.lang.operation_errors_suffix(
                                partial_errors.len(),
                                &partial_errors[0],
                            ));
                        }
                        self.set_notice(text, false);
                    }
                }
                FsMessage::BatchRenamed {
                    result,
                    refresh_dirs,
                } => {
                    match result {
                        Ok(pairs) => {
                            let count = pairs.len();
                            if count > 0 {
                                self.record_undo(Some(UndoAction::RenameBatch { pairs }));
                                self.set_notice(self.lang.bulk_rename_summary(count), false);
                            }
                        }
                        Err(error) => self.set_error(error),
                    }
                    self.refresh_tabs_for_dirs(&refresh_dirs);
                }
                FsMessage::SystemThemeRead { dark } => {
                    self.system_dark = dark;
                    if self.config.theme == ThemeMode::System && self.dark_mode != dark {
                        self.dark_mode = dark;
                        apply_theme(&self.ctx, dark);
                        win_frame::apply_dark_mode(self.window_hwnd, dark);
                    }
                }
                FsMessage::TabDetached { tab_id } => {
                    if self.tabs.len() > 1
                        && let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id)
                    {
                        self.close_tab(index);
                    }
                }
                FsMessage::ClipboardRead { target_dir, native } => {
                    self.complete_paste(target_dir, native);
                }
                FsMessage::VirtualFilesPasted { target_dir, result } => {
                    self.refresh_tabs_for_dirs(&[target_dir]);
                    match result {
                        Ok(created) => {
                            let count = created.len();
                            if !created.is_empty() {
                                self.record_undo(Some(UndoAction::CopyBatch {
                                    entries: created.into_iter().map(|p| (None, p)).collect(),
                                }));
                            }
                            let notice = self.lang.count_elements(count);
                            self.set_notice(notice, false);
                        }
                        Err(error) => self.set_error(error),
                    }
                }
                FsMessage::ConfigReloaded(reloaded) => {
                    self.config = reloaded;
                    self.dark_mode = effective_dark(self.config.theme, self.system_dark);
                    apply_theme(&self.ctx, self.dark_mode);
                    win_frame::apply_dark_mode(self.window_hwnd, self.dark_mode);
                    self.lang = Lang::resolve(self.config.language, self.system_lang);
                    self.favorites = favorites_from_config(&self.config);
                    for tab in &mut self.tabs {
                        tab.folders_first = self.config.folders_first;
                        tab.rebuild_order();
                        tab.rebuild_visible();
                    }
                    self.recent_history
                        .prune(self.config.recent_retention, recent::now_unix());
                    if !self.config.persist_recent_network {
                        self.recent_history.retain_local_only(&self.remote_drives);
                    }
                    self.refresh_available_integrations();
                    self.set_notice(self.lang.strings().notice_config_reloaded, false);
                }
                FsMessage::DefaultExplorerState(enabled) => {
                    self.default_explorer_enabled = enabled;
                }
                FsMessage::DefaultExplorerUpdated(result) => {
                    self.default_explorer_busy = false;
                    match result {
                        Ok(enabled) => {
                            self.default_explorer_enabled = enabled;
                            let notice = if enabled {
                                self.lang.strings().notice_default_explorer_enabled
                            } else {
                                self.lang.strings().notice_default_explorer_disabled
                            };
                            self.set_notice(notice, false);
                        }
                        Err(err) => {
                            self.set_notice(err, true);
                        }
                    }
                }
                FsMessage::Notice { text, is_error } => {
                    self.notice = Some(Notice {
                        text,
                        is_error,
                        kind: NoticeKind::General,
                    });
                }
            }
        }
    }

    pub(crate) fn poll_integration_messages(&mut self) {
        while let Ok(message) = self.integration_rx.try_recv() {
            match message {
                IntegrationMessage::Detected { detected } => {
                    self.detecting_integrations = false;
                    self.cached_wt_exe = detected.windows_terminal.clone();
                    self.cached_gdrive_roots = detected.google_drive_roots.clone();
                    let overwrite = self.detecting_integrations_manual;
                    if self.apply_detected_integrations(&detected, overwrite) {
                        self.config.save_async();
                    }
                    self.refresh_available_integrations();
                }
                IntegrationMessage::Available { available } => {
                    self.available_integrations = available;
                }
                IntegrationMessage::FilePicked { target, path } => {
                    use crate::integrations::FilePickerTarget;
                    match target {
                        FilePickerTarget::SevenZip => {
                            self.config.integrations.seven_zip.path = path;
                            self.config.integrations.seven_zip.enabled = true;
                        }
                        FilePickerTarget::NotepadPlusPlus => {
                            self.config.integrations.notepad_plus_plus.path = path;
                            self.config.integrations.notepad_plus_plus.enabled = true;
                        }
                        FilePickerTarget::Vlc => {
                            self.config.integrations.vlc.path = path;
                            self.config.integrations.vlc.enabled = true;
                        }
                        FilePickerTarget::WindowsDefender => {
                            self.config.integrations.windows_defender.path = path;
                            self.config.integrations.windows_defender.enabled = true;
                        }
                        FilePickerTarget::VsCode => {
                            self.config.integrations.vscode.path = path;
                            self.config.integrations.vscode.enabled = true;
                        }
                        FilePickerTarget::CustomIndex(idx) => {
                            if let Some(custom) = self.config.custom_integrations.get_mut(idx) {
                                custom.command = path.display().to_string();
                                custom.enabled = true;
                            }
                        }
                    }
                    self.config.save_async();
                    self.refresh_available_integrations();
                }
                IntegrationMessage::Notice { text, is_error } => {
                    self.set_notice(text, is_error);
                }
                IntegrationMessage::DefenderFinished { paths, result } => {
                    self.defender_scanning = false;
                    self.defender_result = Some(DefenderResultState { paths, result });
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
        integrations::spawn_detect_integrations(
            self.ctx.clone(),
            self.integration_tx.clone(),
            manual,
        );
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
            self.config.custom_integrations.clone(),
            self.cached_wt_exe.clone(),
            self.cached_gdrive_roots.clone(),
        );
    }

    pub(crate) fn run_integration_action(&mut self, action: IntegrationAction) {
        match &action {
            IntegrationAction::NotepadPlusPlus { file, .. } => self.record_recent(file, false),
            IntegrationAction::SevenZipOpen { archive, .. } => self.record_recent(archive, false),
            IntegrationAction::VlcPlay { target, .. }
            | IntegrationAction::VlcEnqueue { target, .. }
            | IntegrationAction::VsCode { target, .. } => {
                self.record_recent(target, target.is_dir());
            }
            _ => {}
        }
        if matches!(action, IntegrationAction::DefenderScan { .. }) {
            if self.defender_scanning {
                self.set_notice(self.lang.strings().defender_already_running, false);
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
            kind: NoticeKind::General,
        });
    }

    pub(crate) fn set_update_notice(&mut self, text: impl Into<String>, is_error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            is_error,
            kind: NoticeKind::Update,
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

    pub(crate) fn start_update_download(&mut self, info: UpdateInfo) {
        if updater::is_packaged_msix() {
            return;
        }
        self.update_status = UpdateStatus::Downloading;
        updater::spawn_download(self.ctx.clone(), self.update_tx.clone(), info);
    }

    pub(crate) fn poll_update_messages(&mut self) {
        while let Ok(message) = self.update_rx.try_recv() {
            match message {
                UpdateMessage::Checked { result, silent } => match result {
                    Ok(Some(info)) => {
                        self.update_info = Some(info.clone());
                        self.update_status = UpdateStatus::Available;
                        if !silent && !self.settings_open {
                            self.set_update_notice(
                                self.lang.update_available_notice(&info.tag),
                                false,
                            );
                        }
                    }
                    Ok(None) => {
                        self.update_info = None;
                        self.update_status = UpdateStatus::UpToDate;
                        if !silent && !self.settings_open {
                            self.set_update_notice(self.lang.strings().settings_up_to_date, false);
                        }
                    }
                    Err(error) => {
                        self.update_status = UpdateStatus::Error(error);
                        if !silent && !self.settings_open {
                            self.set_update_notice(self.lang.strings().update_check_failed, true);
                        }
                    }
                },
                UpdateMessage::DownloadFailed(error) => {
                    self.set_update_notice(self.lang.update_failed_notice(&error), true);
                    self.update_status = UpdateStatus::Error(error);
                }
                UpdateMessage::InstallerStarted => {
                    self.update_close_allowed = true;
                }
                UpdateMessage::CloseForUpdate => {
                    self.update_close_allowed = true;
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn record_undo(&mut self, undo: Option<UndoAction>) {
        if let Some(action) = undo {
            self.undo_history.record(action);
        }
    }

    pub(crate) fn undo_last(&mut self) {
        let s = self.lang.strings();
        if self.undo_in_progress {
            self.set_notice(s.notice_undo_wait, false);
            return;
        }
        let Some(action) = self.undo_history.pop_undo() else {
            self.set_notice(s.notice_undo_empty, false);
            return;
        };

        self.undo_in_progress = true;
        self.set_notice(s.notice_undoing, false);
        undo::spawn_undo(self.ctx.clone(), self.fs_tx.clone(), action);
    }

    pub(crate) fn redo_last(&mut self) {
        let s = self.lang.strings();
        if self.undo_in_progress {
            self.set_notice(s.notice_undo_wait, false);
            return;
        }
        let Some(action) = self.undo_history.pop_redo() else {
            self.set_notice(s.notice_redo_empty, false);
            return;
        };
        if !action.can_redo() {
            self.set_notice(s.notice_redo_unavailable, false);
            return;
        }
        self.undo_in_progress = true;
        self.set_notice(s.notice_redoing, false);
        undo::spawn_redo(self.ctx.clone(), self.fs_tx.clone(), action);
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
            text.push_str(
                &self
                    .lang
                    .operation_errors_suffix(outcome.errors.len(), &outcome.errors[0]),
            );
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
            self.set_error(self.lang.strings().notice_op_in_progress);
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
            self.set_notice(self.lang.transfer_queued_notice(queued_count), false);
        }
    }

    fn start_transfer(&mut self, queued: QueuedTransfer) {
        let op_id = queued.id;
        let title = self
            .lang
            .transfer_title(queued.mode == TransferMode::Copy, queued.sources.len());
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
            let Some(current_dir) = tab.current_dir() else {
                continue;
            };
            if tab.search.active {
                if dirs
                    .iter()
                    .any(|directory| path_is_within(directory, current_dir))
                {
                    restart_searches.push(index);
                }
            } else if dirs
                .iter()
                .any(|directory| same_path(directory, current_dir))
            {
                reloads.push((index, current_dir.to_path_buf()));
            }
        }

        for (index, _path) in reloads {
            self.refresh_tab_in_place(index);
        }
        for index in restart_searches {
            self.restart_search_for_tab(index);
        }
    }

    /// Refresca una pestaña de carpeta real en segundo plano preservando la
    /// selección actual (cuando siga existiendo), el filtro y la posición de scroll.
    pub(crate) fn refresh_tab_in_place(&mut self, tab_index: usize) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let Some(path) = tab.current_dir().map(std::path::Path::to_path_buf) else {
            return;
        };
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        let tab_id = tab.id;
        tab.pending_request = Some(request_id);
        tab.pending_preserve_state = true;
        fs_ops::spawn_load_dir(
            self.ctx.clone(),
            self.fs_tx.clone(),
            tab_id,
            request_id,
            path,
            self.visibility_options(),
        );
    }

    pub(crate) fn poll_file_watcher(&mut self) {
        let Some(watcher) = &mut self.file_watcher else {
            return;
        };
        let affected = watcher.poll();
        if affected.is_empty() {
            return;
        }

        let index = self.active_tab;
        let should_reload = self
            .tabs
            .get(index)
            .and_then(|tab| tab.current_dir())
            .is_some_and(|current_dir| {
                affected
                    .iter()
                    .any(|directory| same_path(directory, current_dir))
            });

        if !should_reload {
            return;
        }

        self.ctx.request_repaint();
        if self.tabs[index].search.active {
            self.restart_search_for_tab(index);
        } else {
            self.refresh_tab_in_place(index);
        }
    }

    /// Comprobador ligero cada 5 s para rutas de red/SMB (donde ReadDirectoryChangesW
    /// no siempre notifica), activo únicamente cuando la ventana tiene el foco y no
    /// está minimizada. En rutas locales o sin foco no programa repintados (0 % CPU).
    pub(crate) fn poll_network_active_tab(&mut self, ctx: &egui::Context) {
        const NETWORK_POLL_INTERVAL: Duration = Duration::from_secs(5);

        let is_network_active = self
            .tabs
            .get(self.active_tab)
            .and_then(|tab| tab.current_dir())
            .is_some_and(|dir| crate::network::is_network_path(dir, &self.remote_drives));

        if !is_network_active {
            self.network_poll_last = None;
            return;
        }

        let (focused, minimized) = ctx.input(|input| {
            (
                input.focused,
                input.viewport().minimized.unwrap_or(false),
            )
        });
        if !focused || minimized {
            self.network_poll_last = None;
            return;
        }

        let now = Instant::now();
        let last = *self.network_poll_last.get_or_insert(now);
        let elapsed = now.saturating_duration_since(last);
        if elapsed >= NETWORK_POLL_INTERVAL {
            self.network_poll_last = Some(now);
            let index = self.active_tab;
            if !self.tabs[index].loading && !self.tabs[index].search.active {
                self.refresh_tab_in_place(index);
            }
            ctx.request_repaint_after(NETWORK_POLL_INTERVAL);
        } else {
            ctx.request_repaint_after(NETWORK_POLL_INTERVAL - elapsed);
        }
    }

    pub(crate) fn sync_file_watcher(&mut self) {
        if self.file_watcher.is_none() {
            return;
        }
        let mut paths = Vec::new();
        if let Some(tab) = self.tabs.get(self.active_tab)
            && let Some(current_dir) = tab.current_dir()
        {
            paths.push(current_dir.to_path_buf());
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
        let Some(root) = tab.current_dir().map(Path::to_path_buf) else {
            return;
        };
        let tab_id = tab.id;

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

        if self.active().is_archive() {
            let Some((archive_path, inner_path, virtual_path)) = self
                .active()
                .archive_location()
                .and_then(|(arch, _)| {
                    self.active()
                        .single_selected_archive_entry()
                        .map(|entry| {
                            (
                                arch.to_path_buf(),
                                entry.inner_path.clone(),
                                entry.virtual_path.clone(),
                            )
                        })
                })
            else {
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

            if self.preview.requested_path.as_deref() == Some(virtual_path.as_path()) {
                self.preview.pending_path = None;
                self.preview.pending_since = None;
                return;
            }
            if self.preview.pending_path.as_deref() != Some(virtual_path.as_path()) {
                self.preview.pending_path = Some(virtual_path.clone());
                self.preview.pending_since = Some(Instant::now());
            }
            if self
                .preview
                .pending_since
                .is_some_and(|since| since.elapsed() >= PREVIEW_DEBOUNCE)
            {
                self.preview.pending_path = None;
                self.preview.pending_since = None;
                self.start_archive_preview(archive_path, inner_path, virtual_path);
            } else {
                self.ctx.request_repaint_after(DEBOUNCE_REPAINT);
            }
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

    pub(crate) fn start_archive_preview(
        &mut self,
        archive_path: PathBuf,
        inner_path: String,
        virtual_path: PathBuf,
    ) {
        let request_id = self.next_preview_request_id;
        self.next_preview_request_id = self.next_preview_request_id.wrapping_add(1);

        self.preview.request_id = request_id;
        self.preview.requested_path = Some(virtual_path.clone());
        self.preview.loading = true;
        self.preview.data = None;
        self.preview.texture = None;
        self.preview.error = None;
        self.preview.pending_path = None;
        self.preview.pending_since = None;

        archive::spawn_preview_entry(
            self.ctx.clone(),
            self.preview_tx.clone(),
            request_id,
            archive_path,
            inner_path,
            virtual_path,
        );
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
            self.set_error(self.lang.strings().notice_op_in_progress);
            return;
        }

        if permanent {
            self.dialog = Some(Dialog::ConfirmDelete { paths });
            return;
        }

        let Some(op_id) = self.begin_operation(
            self.lang.strings().notice_trashing,
            false,
            paths.clone(),
        ) else {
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

        let Some(op_id) = self.begin_operation(
            self.lang.strings().notice_deleting_permanent,
            false,
            paths.clone(),
        ) else {
            return;
        };

        fs_ops::spawn_delete_permanent(self.ctx.clone(), self.fs_tx.clone(), op_id, paths);
    }

    pub(crate) fn open_rename_dialog(&mut self, path: PathBuf) {
        if self.active_operation.is_some() {
            self.set_error(self.lang.strings().notice_op_in_progress);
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
            _ => self.open_bulk_rename(),
        }
    }

    pub(crate) fn open_bulk_rename(&mut self) {
        let tab = self.active();
        if tab.is_recycle_bin() || tab.is_archive() {
            return;
        }
        let entries = tab.active_entries();
        let sources: Vec<BulkRenameSource> = tab
            .order
            .iter()
            .filter_map(|&index| {
                let entry = entries.get(index)?;
                tab.selected
                    .contains(&entry.path)
                    .then(|| BulkRenameSource {
                        path: entry.path.clone(),
                        is_dir: entry.is_dir,
                    })
            })
            .collect();
        if sources.len() < 2 {
            if let Some(single) = sources.first() {
                self.open_rename_dialog(single.path.clone());
            }
            return;
        }
        let existing_names_lower: HashSet<String> = tab
            .entries
            .iter()
            .map(|entry| entry.name_lower.clone())
            .collect();
        self.bulk_rename = Some(BulkRenameState::new(sources, existing_names_lower));
    }

    pub(crate) fn execute_rename(&mut self, path: PathBuf, new_name: String) {
        let Some(op_id) = self.begin_operation(self.lang.strings().notice_renaming, false, Vec::new())
        else {
            return;
        };

        fs_ops::spawn_rename(self.ctx.clone(), self.fs_tx.clone(), op_id, path, new_name);
    }

    pub(crate) fn open_new_folder_dialog(&mut self, parent: PathBuf) {
        if self.active_operation.is_some() {
            self.set_error(self.lang.strings().notice_op_in_progress);
            return;
        }

        let existing_names_lower = self.loaded_names_lower_for(&parent);
        let suggested = crate::util::suggest_unique_name(
            self.lang.strings().dlg_new_folder_default,
            true,
            &existing_names_lower,
        );
        self.dialog = Some(Dialog::NewFolder {
            parent,
            input: suggested,
            existing_names_lower,
            focus: true,
        });
    }

    pub(crate) fn open_new_notepad_file_dialog(&mut self, parent: PathBuf) {
        let existing_names_lower = self.loaded_names_lower_for(&parent);
        let suggested = crate::util::suggest_unique_name(
            self.lang.strings().dlg_new_notepad_default,
            false,
            &existing_names_lower,
        );
        self.dialog = Some(Dialog::NewNotepadFile {
            parent,
            input: suggested,
            existing_names_lower,
            focus: true,
            request_id: None,
            create_error: None,
        });
    }

    fn loaded_names_lower_for(&self, parent: &Path) -> HashSet<String> {
        self.tabs
            .iter()
            .find(|tab| tab.current_dir().is_some_and(|dir| same_path(dir, parent)))
            .map(|tab| {
                tab.entries
                    .iter()
                    .map(|entry| entry.name_lower.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn execute_create_folder(&mut self, parent: PathBuf, name: String) {
        let Some(op_id) =
            self.begin_operation(self.lang.strings().notice_creating_folder, false, Vec::new())
        else {
            return;
        };

        fs_ops::spawn_create_folder(self.ctx.clone(), self.fs_tx.clone(), op_id, parent, name);
    }

    pub(crate) fn execute_create_file(&mut self, parent: PathBuf, name: String) -> u64 {
        let request_id = self.next_request_id;
        self.next_request_id += 1;
        fs_ops::spawn_create_file(self.ctx.clone(), self.fs_tx.clone(), request_id, parent, name);
        request_id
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

        #[cfg(not(feature = "hidden-qa"))]
        crate::shell::spawn_sync_windows_pin(path.clone(), !already_pinned);
        #[cfg(feature = "hidden-qa")]
        if crate::hidden_qa::config_path().is_none() {
            crate::shell::spawn_sync_windows_pin(path.clone(), !already_pinned);
        }

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let message = if already_pinned {
            self.lang.pin_removed_notice(&name)
        } else {
            self.lang.pin_added_notice(&name)
        };
        self.set_notice(message, false);
    }

    pub(crate) fn apply_context_action(&mut self, action: ContextAction, tab_index: usize) {
        match action {
            ContextAction::Open { path, is_dir } => self.open_entry_in_tab(tab_index, path, is_dir),
            ContextAction::Copy(paths) => self.set_file_clipboard(paths, false),
            ContextAction::Cut(paths) => self.set_file_clipboard(paths, true),
            ContextAction::Paste { target_dir } => self.paste_into(target_dir),
            ContextAction::Rename { path } => {
                if self.tabs.get(tab_index).is_some_and(|tab| tab.selected.len() >= 2) {
                    self.active_tab = tab_index;
                    self.open_bulk_rename();
                } else {
                    self.open_rename_dialog(path);
                }
            }
            ContextAction::CopyPath(paths) => self.copy_paths_text(paths),
            ContextAction::OpenInExplorer(path) => self.spawn_open_in_explorer(path, false),
            ContextAction::Integration(action) => self.run_integration_action(action),
            ContextAction::Delete { paths, permanent } => self.delete_paths(paths, permanent),
            ContextAction::NewFolder { parent } => self.open_new_folder_dialog(parent),
            ContextAction::NewNotepadFile { parent } => self.open_new_notepad_file_dialog(parent),
            ContextAction::OpenNewTab { path } => self.open_new_tab(path),
            ContextAction::OpenNewWindow { path } => {
                fs_ops::spawn_new_window(self.ctx.clone(), self.fs_tx.clone(), path, None);
            }
            ContextAction::TogglePin(path) => self.toggle_pin(path),
            ContextAction::Properties(paths) => self.open_properties(paths),
            ContextAction::Refresh => self.reload_tab(tab_index),
        }
    }

    fn spawn_open_in_explorer(&self, path: PathBuf, select: bool) {
        let ctx = self.ctx.clone();
        let tx = self.fs_tx.clone();
        let _ = std::thread::Builder::new()
            .name("yex-explorer".to_owned())
            .spawn(move || {
                if let Err(text) = shell::open_in_windows_explorer(&path, select) {
                    let _ = tx.send(FsMessage::Notice {
                        text,
                        is_error: true,
                    });
                    ctx.request_repaint();
                }
            });
    }

    fn prepare_existing_file_address(&mut self, tab_index: usize, path: &Path, parent: &Path) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let in_parent = matches!(&tab.location, TabLocation::Path(current) if same_path(current, parent))
            && !tab.loading
            && tab.error.is_none();
        if in_parent {
            if tab.search.active {
                tab.set_search_active(false);
            }
            if !tab.filter.is_empty() && address_filter_hides_path(tab, path) {
                tab.filter.clear();
                tab.filter_lower.clear();
                tab.filter_glob = None;
                tab.rebuild_visible();
            }
            tab.pending_select = Some(path.to_path_buf());
            tab.select_pending();
            tab.path_input = tab.location.display_input();
        } else {
            self.navigate_tab(tab_index, parent.to_path_buf());
            if let Some(tab) = self.tabs.get_mut(tab_index) {
                tab.pending_select = Some(path.to_path_buf());
            }
        }
    }

    pub(crate) fn apply_address_resolution(
        &mut self,
        tab_index: usize,
        resolution: AddressResolution,
    ) {
        if tab_index >= self.tabs.len() {
            return;
        }
        match resolution {
            AddressResolution::Directory(path) => self.navigate_tab(tab_index, path),
            AddressResolution::VirtualZip(path) => {
                self.load_tab_location(
                    tab_index,
                    TabLocation::Archive {
                        archive_path: path,
                        inner_path: String::new(),
                    },
                    true,
                );
            }
            AddressResolution::ExistingFile { path, parent, .. } => {
                self.prepare_existing_file_address(tab_index, &path, &parent);
                self.record_recent(&path, false);
                self.notice = None;
                fs_ops::spawn_open_path(self.ctx.clone(), self.fs_tx.clone(), path);
            }
            AddressResolution::MissingWithExistingParent { requested, parent } => {
                let already_there = self.tabs.get(tab_index).is_some_and(|tab| {
                    matches!(&tab.location, TabLocation::Path(current) if same_path(current, &parent))
                        && !tab.loading
                        && tab.error.is_none()
                });
                if already_there {
                    let tab = &mut self.tabs[tab_index];
                    tab.path_input = tab.location.display_input();
                    tab.path_edit_mode = false;
                } else {
                    self.navigate_tab(tab_index, parent.clone());
                }
                self.dialog = Some(Dialog::AddressError {
                    requested,
                    opened_parent: Some(parent),
                });
            }
            AddressResolution::MissingWithMissingParent { requested } => {
                if let Some(tab) = self.tabs.get_mut(tab_index) {
                    tab.path_input = tab.location.display_input();
                    tab.path_edit_mode = false;
                }
                self.dialog = Some(Dialog::AddressError {
                    requested,
                    opened_parent: None,
                });
            }
        }
    }

    pub(crate) fn open_entry_in_tab(&mut self, tab_index: usize, path: PathBuf, is_dir: bool) {
        if is_dir {
            self.navigate_tab(tab_index, path);
        } else if archive::is_zip_path(&path) {
            self.load_tab_location(
                tab_index,
                TabLocation::Archive {
                    archive_path: path,
                    inner_path: String::new(),
                },
                true,
            );
        } else {
            self.notice = None;
            fs_ops::spawn_open_path(self.ctx.clone(), self.fs_tx.clone(), path);
        }
    }

    pub(crate) fn handle_archive_action(&mut self, tab_index: usize, action: ArchiveAction) {
        let Some(archive_path) = self
            .tabs
            .get(tab_index)
            .and_then(|tab| tab.archive_location())
            .map(|(arch, _)| arch.to_path_buf())
        else {
            return;
        };

        match action {
            ArchiveAction::EnterDir(inner_path) => {
                self.load_tab_location(
                    tab_index,
                    TabLocation::Archive {
                        archive_path,
                        inner_path,
                    },
                    true,
                );
            }
            ArchiveAction::OpenFile(inner_path) => {
                archive::spawn_open_entry(
                    self.ctx.clone(),
                    self.archive_tx.clone(),
                    archive_path,
                    inner_path,
                );
            }
            ArchiveAction::CopyEntries(inner_paths) => {
                if !inner_paths.is_empty() && !self.archive_busy {
                    self.archive_busy = true;
                    archive::spawn_copy_entries(
                        self.ctx.clone(),
                        self.archive_tx.clone(),
                        archive_path,
                        inner_paths,
                    );
                }
            }
            ArchiveAction::ExtractSelected(inner_paths) => {
                if !inner_paths.is_empty() {
                    self.open_extract_archive_dialog(archive_path, Some(inner_paths));
                }
            }
            ArchiveAction::ExtractAll => {
                self.open_extract_archive_dialog(archive_path, None);
            }
        }
    }

    fn open_extract_archive_dialog(
        &mut self,
        archive_path: PathBuf,
        selected_inner_paths: Option<Vec<String>>,
    ) {
        let default_dest = {
            let parent = archive_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.home_dir.clone());
            let stem = archive_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "extracted".to_owned());
            parent.join(stem)
        };
        self.extract_archive = Some(ExtractArchiveState {
            archive_path,
            selected_inner_paths,
            target_input: default_dest.display().to_string(),
            focus_input: true,
        });
    }

    pub(crate) fn handle_tab_action_for(&mut self, tab_index: usize, action: TabAction) {
        match action {
            TabAction::Open { path, is_dir } => self.open_entry_in_tab(tab_index, path, is_dir),
            TabAction::Retry => self.reload_tab(tab_index),
            TabAction::Context(action) => self.apply_context_action(action, tab_index),
            TabAction::Trash(action) => self.handle_trash_action(tab_index, action),
            TabAction::Archive(action) => self.handle_archive_action(tab_index, action),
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
            TabAction::SetColumnWidths(widths) => {
                let clamped = widths.clamped();
                if self.config.column_widths != clamped {
                    self.config.column_widths = clamped;
                    self.config.save_async();
                }
            }
            TabAction::ResetColumnWidths => {
                self.config.column_widths.reset();
                self.config.save_async();
                self.set_notice(self.lang.strings().notice_column_widths_reset, false);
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

        // Ctrl+K abre/cierra la paleta rápida incluso si hay texto enfocado.
        let toggle_palette = self
            .ctx
            .input_mut(|input| input.consume_key(Modifiers::CTRL, Key::K));
        if toggle_palette && (self.palette.is_some() || !self.overlay_open()) {
            if self.palette.is_some() {
                self.palette = None;
                self.ctx.memory_mut(|mem| mem.surrender_focus(egui::Id::unique("yex_palette_query")));
                self.restore_view_focus();
            } else {
                self.open_palette();
            }
            return;
        }

        if self.dialog.is_some()
            || self.settings_open
            || self.properties.is_some()
            || self.smb_login.is_some()
            || !self.conflicts.is_empty()
            || self.close_confirmation.is_some()
            || self.bulk_rename.is_some()
            || self.extract_archive.is_some()
            || self.palette.is_some()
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

        // Zoom de vistas con Ctrl + + / Ctrl + - (incluyendo teclado numérico).
        let can_zoom_view = !self.active().is_recycle_bin() && !self.active().is_archive();
        if can_zoom_view && !self.ctx.egui_wants_keyboard_input() {
            let zoom_in = ctx.input_mut(|input| {
                input.consume_key(Modifiers::CTRL, Key::Plus)
                    || input.consume_key(Modifiers::CTRL, Key::Equals)
                    || input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Plus)
                    || input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Equals)
            });
            let zoom_out = ctx.input_mut(|input| {
                input.consume_key(Modifiers::CTRL, Key::Minus)
                    || input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Minus)
            });
            if zoom_in {
                self.step_view_mode(true);
            } else if zoom_out {
                self.step_view_mode(false);
            }
        }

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
            let path = self
                .active()
                .current_dir()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.home_dir.clone());
            fs_ops::spawn_new_window(self.ctx.clone(), self.fs_tx.clone(), path, None);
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

        let text_focus = ctx.text_edit_focused();
        let popup_open = egui::Popup::is_any_open(&ctx);

        let focus_path = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::L))
            || ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::D))
            || (!text_focus
                && !popup_open
                && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F4)));
        let focus_filter = (ctx.input(|input| !input.modifiers.shift && !input.modifiers.alt)
            && ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::F)))
            || (!text_focus
                && !popup_open
                && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F3)));
        if focus_path {
            let tab = self.active_mut();
            tab.path_edit_mode = true;
            tab.path_input = tab.location.display_input();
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

        if toggle_preview {
            self.toggle_preview();
        }
        if toggle_search && !self.active().is_recycle_bin() && !self.active().is_archive() {
            let index = self.active_tab;
            let active = !self.tabs[index].search.active;
            self.tabs[index].set_search_active(active);
            if active {
                self.tabs[index].filter_select_all = !self.tabs[index].filter.is_empty();
                self.tabs[index].filter_focus_input = true;
            }
            self.sync_search();
        }

        if !text_focus && !popup_open {
            let undo_redo_allowed = {
                let tab = self.active();
                file_undo_redo_allowed(
                    text_focus,
                    popup_open,
                    tab.path_edit_mode,
                    tab.focus_path_input,
                    tab.filter_focus_input,
                    self.overlay_open(),
                )
            };
            if undo_redo_allowed {
                let ctrl_key = |key: Key, shift: bool| {
                    ctx.input(|input| {
                        input.events.iter().any(|event| {
                            matches!(
                                event,
                                egui::Event::Key {
                                    key: ev_key,
                                    pressed: true,
                                    modifiers,
                                    ..
                                } if *ev_key == key
                                    && modifiers.ctrl
                                    && modifiers.shift == shift
                                    && !modifiers.alt
                            )
                        })
                    })
                };
                let undo = ctrl_key(Key::Z, false)
                    && ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Z));
                let redo = (ctrl_key(Key::Y, false)
                    && ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Y)))
                    || (ctrl_key(Key::Z, true)
                        && ctx.input_mut(|input| {
                            input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Z)
                        }));
                if undo {
                    self.undo_last();
                } else if redo {
                    self.redo_last();
                }
            }

            let active_tab = self.active_tab;
            let now = Instant::now();
            let prefix_active = self.tabs[active_tab].type_ahead_active(now);
            let typed = ctx.input(|input| {
                if input.modifiers.ctrl || input.modifiers.alt || input.modifiers.command {
                    return String::new();
                }
                let mut out = String::new();
                for event in &input.events {
                    if let egui::Event::Text(text) = event {
                        for ch in text.chars() {
                            if ch.is_control() {
                                continue;
                            }
                            if ch.is_whitespace() {
                                if prefix_active || !out.is_empty() {
                                    out.push(ch);
                                }
                            } else {
                                out.push(ch);
                            }
                        }
                    }
                }
                out
            });
            if !typed.is_empty() {
                self.tabs[active_tab].type_ahead(&typed);
            }
            let space_clean_modifiers = ctx.input(|input| {
                !input.modifiers.shift && !input.modifiers.alt && !input.modifiers.ctrl
            });
            let ctrl_space =
                ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Space));
            let space = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Space));
            if ctrl_space
                || (space
                    && space_clean_modifiers
                    && typed.is_empty()
                    && !prefix_active)
            {
                self.tabs[active_tab].toggle_focus_selection();
            }

            let ctrl_v_consumed = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::V));
            if clipboard_shortcut.is_none()
                && (native_paste_edge || ctrl_v_consumed)
                && native_clipboard::is_file_list_available()
            {
                clipboard_shortcut = Some(ClipboardShortcut::Paste);
            }

            // Alt+Arrow debe consumirse antes que la navegación sin modificadores:
            // `consume_key` ignora Shift/Alt extra en su comparación lógica.
            let back = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowLeft));
            let forward = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowRight));
            let up = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowUp));
            let reload = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F5));
            let up_level =
                ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Backspace));
            let select_all = ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::A));
            let clear_selection =
                ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
            let properties = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::Enter));
            let open = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));

            let permanent_delete =
                ctx.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::Delete));
            let delete = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Delete));
            let rename = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F2));
            let new_folder = ctx.input_mut(|input| {
                input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::N)
            });
            let copy_path_shortcut = ctx.input_mut(|input| {
                input.consume_key(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::C)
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
            let in_recycle_bin = self.tabs[active_tab].is_recycle_bin();
            let in_archive = self.tabs[active_tab].is_archive();
            let nav_keys = [
                (Key::ArrowUp, NavDirection::Up),
                (Key::ArrowDown, NavDirection::Down),
                (Key::ArrowLeft, NavDirection::Left),
                (Key::ArrowRight, NavDirection::Right),
                (Key::Home, NavDirection::Home),
                (Key::End, NavDirection::End),
                (Key::PageUp, NavDirection::PageUp),
                (Key::PageDown, NavDirection::PageDown),
            ];
            for (modifiers, mode) in [
                (Modifiers::CTRL, NavMode::MoveFocusOnly),
                (Modifiers::SHIFT, NavMode::ExtendRange),
                (Modifiers::NONE, NavMode::Simple),
            ] {
                for (key, direction) in nav_keys {
                    if ctx.input_mut(|input| input.consume_key(modifiers, key)) {
                        self.tabs[active_tab].navigate(direction, mode);
                    }
                }
            }
            if select_all {
                self.tabs[active_tab].select_all_visible();
            }
            if clear_selection {
                self.tabs[active_tab].clear_selection();
            }
            if in_recycle_bin {
                if (permanent_delete || delete) && !self.trash_busy {
                    let items = self.tabs[active_tab].selected_trash_items();
                    if !items.is_empty() {
                        self.dialog = Some(Dialog::ConfirmTrashPurge { items });
                    }
                }
            } else if in_archive {
                if open
                    && let Some(entry) = self.tabs[active_tab].single_selected_archive_entry()
                {
                    let inner = entry.inner_path.clone();
                    let is_dir = entry.is_dir;
                    self.handle_archive_action(
                        active_tab,
                        if is_dir {
                            ArchiveAction::EnterDir(inner)
                        } else {
                            ArchiveAction::OpenFile(inner)
                        },
                    );
                }
                if matches!(clipboard_shortcut, Some(ClipboardShortcut::Copy)) {
                    let selected_inner = self.tabs[active_tab].selected_archive_inner_paths();
                    if !selected_inner.is_empty() {
                        self.handle_archive_action(
                            active_tab,
                            ArchiveAction::CopyEntries(selected_inner),
                        );
                    }
                }
            } else {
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
                if new_folder
                    && let Some(parent) = self.active().current_dir().map(Path::to_path_buf)
                {
                    self.open_new_folder_dialog(parent);
                }
                if copy_path_shortcut {
                    let mut selected: Vec<PathBuf> =
                        self.tabs[active_tab].selected.iter().cloned().collect();
                    selected.sort_by_key(|path| path.to_string_lossy().to_lowercase());
                    if !selected.is_empty() {
                        self.copy_paths_text(selected);
                    } else if let Some(dir) =
                        self.tabs[active_tab].current_dir().map(Path::to_path_buf)
                    {
                        self.copy_paths_text(vec![dir]);
                    }
                }
                if properties {
                    let mut selected: Vec<PathBuf> =
                        self.tabs[active_tab].selected.iter().cloned().collect();
                    selected.sort_by_key(|path| path.to_string_lossy().to_lowercase());
                    if selected.is_empty() {
                        if let Some(dir) = self.tabs[active_tab].current_dir().map(Path::to_path_buf)
                        {
                            self.open_properties(vec![dir]);
                        }
                    } else {
                        self.open_properties(selected);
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
    }

    pub(crate) fn apply_toolbar_action(&mut self, action: ToolbarAction) {
        match action {
            ToolbarAction::Back => self.go_back(),
            ToolbarAction::Forward => self.go_forward(),
            ToolbarAction::Up => self.go_up(),
            ToolbarAction::Reload => self.reload_active(),
            ToolbarAction::Navigate(path) => self.navigate_active(path),
            ToolbarAction::SubmitAddress(path) => {
                let request_id = self.next_request_id;
                self.next_request_id = self.next_request_id.wrapping_add(1);
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.pending_address_request = Some(request_id);
                    fs_ops::spawn_resolve_address(
                        self.ctx.clone(),
                        self.fs_tx.clone(),
                        tab.id,
                        request_id,
                        path,
                    );
                }
            }
            ToolbarAction::NavigateArchive(archive_path, inner_path) => {
                let index = self.active_tab;
                self.load_tab_location(
                    index,
                    TabLocation::Archive {
                        archive_path,
                        inner_path,
                    },
                    true,
                );
            }
            ToolbarAction::OpenSettings => self.open_settings(),
            ToolbarAction::ToggleSearch => {
                if !self.active().is_recycle_bin() && !self.active().is_archive() {
                    let index = self.active_tab;
                    let active = !self.tabs[index].search.active;
                    self.tabs[index].set_search_active(active);
                    self.sync_search();
                }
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

    pub(crate) fn step_view_mode(&mut self, zoom_in: bool) {
        let next = if zoom_in {
            self.config.view_mode.zoom_in()
        } else {
            self.config.view_mode.zoom_out()
        };
        if next != self.config.view_mode {
            self.config.view_mode = next;
            self.thumbnails.cancel_pending();
            self.config.save_async();
        }
    }

    pub(crate) fn open_settings(&mut self) {
        self.settings_open = true;
        if !updater::is_packaged_msix() {
            let ctx = self.ctx.clone();
            let tx = self.fs_tx.clone();
            let _ = std::thread::Builder::new()
                .name("yex-default-explorer-check".to_owned())
                .spawn(move || {
                    let enabled = shell::is_default_folder_explorer();
                    let _ = tx.send(FsMessage::DefaultExplorerState(enabled));
                    ctx.request_repaint();
                });
        }
    }

    pub(crate) fn request_set_default_explorer(&mut self, enabled: bool) {
        if self.default_explorer_busy || updater::is_packaged_msix() {
            return;
        }
        self.default_explorer_busy = true;
        let ctx = self.ctx.clone();
        let tx = self.fs_tx.clone();
        let _ = std::thread::Builder::new()
            .name("yex-default-explorer-set".to_owned())
            .spawn(move || {
                let result = shell::set_default_folder_explorer(enabled).map(|()| enabled);
                let _ = tx.send(FsMessage::DefaultExplorerUpdated(result));
                ctx.request_repaint();
            });
    }

    pub(crate) fn spawn_reload_config(&self) {
        let ctx = self.ctx.clone();
        let tx = self.fs_tx.clone();
        let _ = std::thread::Builder::new()
            .name("yex-reload-config".to_owned())
            .spawn(move || {
                let loaded = Config::load();
                let _ = tx.send(FsMessage::ConfigReloaded(loaded));
                ctx.request_repaint();
            });
    }

    pub(crate) fn spawn_open_config_toml(&self) {
        let cfg_snapshot = self.config.clone();
        let ctx = self.ctx.clone();
        let tx = self.fs_tx.clone();
        let _ = std::thread::Builder::new()
            .name("yex-open-config".to_owned())
            .spawn(move || {
                let path = crate::config::config_path();
                if !path.exists() {
                    cfg_snapshot.save_blocking();
                }
                if let Err(text) = shell::open_path_native(&path) {
                    let _ = tx.send(FsMessage::Notice {
                        text,
                        is_error: true,
                    });
                    ctx.request_repaint();
                }
            });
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
        let lang = self.lang;
        let s = lang.strings();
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
                            ui.label(RichText::new(s.status_defender_scanning).size(12.0).weak());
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
                                ui.label(RichText::new(s.status_preparing).size(12.0).weak());
                            }
                        } else if tab.loading {
                            let label = if tab.is_recycle_bin() {
                                s.trash_reading
                            } else if tab.is_archive() {
                                s.archive_reading
                            } else {
                                s.view_reading_folder
                            };
                            ui.label(RichText::new(label).size(12.0).weak());
                        } else if tab.error.is_some() {
                            let color = ui.visuals().error_fg_color;
                            ui.label(
                                RichText::new(s.status_folder_load_error)
                                    .size(12.0)
                                    .color(color)
                                    .strong(),
                            );
                        } else if tab.is_archive() {
                            let total = tab.archive_entries.len();
                            let shown = tab.visible.len();
                            let count_text = if tab.filter.is_empty() {
                                lang.count_elements(total)
                            } else {
                                lang.elements_of_total(shown, total)
                            };
                            ui.label(RichText::new(count_text).size(12.0));

                            if !tab.selected.is_empty() {
                                let selected_size: u64 = tab
                                    .archive_entries
                                    .iter()
                                    .filter(|e| !e.is_dir && tab.selected.contains(&e.virtual_path))
                                    .map(|e| e.size)
                                    .sum();
                                status_divider(ui, border);
                                let sel_text = if selected_size > 0 {
                                    format!(
                                        "{} · {}",
                                        lang.count_selected(tab.selected.len()),
                                        format_size(selected_size)
                                    )
                                } else {
                                    lang.count_selected(tab.selected.len())
                                };
                                ui.label(RichText::new(sel_text).size(12.0).weak());
                            }
                        } else if tab.is_recycle_bin() {
                            let total = tab.trash_entries.len();
                            let shown = tab.visible.len();
                            let count_text = if tab.filter.is_empty() {
                                lang.count_elements(total)
                            } else {
                                lang.elements_of_total(shown, total)
                            };
                            ui.label(RichText::new(count_text).size(12.0));

                            if !tab.selected.is_empty() {
                                status_divider(ui, border);
                                ui.label(
                                    RichText::new(lang.count_selected(tab.selected.len()))
                                        .size(12.0),
                                );

                                let (selected_sized, selected_bytes) = tab
                                    .trash_entries
                                    .iter()
                                    .filter(|entry| tab.selected.contains(&entry.id_key))
                                    .fold((0usize, 0u64), |(count, bytes), entry| match entry.size
                                    {
                                        TrashSize::Bytes(size) => {
                                            (count + 1, bytes.saturating_add(size))
                                        }
                                        _ => (count, bytes),
                                    });
                                if selected_sized > 0 {
                                    status_divider(ui, border);
                                    ui.label(
                                        RichText::new(format_size(selected_bytes))
                                            .size(12.0)
                                            .weak(),
                                    );
                                }
                            }
                        } else if tab.search.active {
                            if tab.filter.trim().is_empty() {
                                ui.label(
                                    RichText::new(s.status_search_active_hint)
                                        .size(12.0)
                                        .weak(),
                                );
                            } else if tab.search.loading {
                                ui.label(
                                    RichText::new(lang.search_status_progress(tab.search.found))
                                        .size(12.0)
                                        .weak(),
                                );
                            } else if tab.search.error.is_some() {
                                let color = ui.visuals().error_fg_color;
                                ui.label(
                                    RichText::new(s.status_search_error)
                                        .size(12.0)
                                        .color(color)
                                        .strong(),
                                );
                            } else {
                                let total = tab.search.results.len();
                                let mut text = lang.search_results_in_subfolders(total);
                                if tab.search.truncated {
                                    text.push_str(
                                        &lang.search_truncated_suffix(search::result_limit()),
                                    );
                                }
                                if tab.search.errors > 0 {
                                    text.push_str(&lang.search_errors_suffix(tab.search.errors));
                                }
                                ui.label(RichText::new(text).size(12.0));
                                if !tab.selected.is_empty() {
                                    status_divider(ui, border);
                                    ui.label(
                                        RichText::new(lang.count_selected(tab.selected.len()))
                                            .size(12.0),
                                    );
                                }
                            }
                        } else {
                            let total = tab.entries.len();
                            let shown = tab.visible.len();
                            let count_text = if tab.filter.is_empty() {
                                lang.count_elements(total)
                            } else {
                                lang.elements_of_total(shown, total)
                            };
                            ui.label(RichText::new(count_text).size(12.0));

                            if !tab.selected.is_empty() {
                                status_divider(ui, border);
                                ui.label(
                                    RichText::new(lang.count_selected(tab.selected.len()))
                                        .size(12.0),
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
                                .on_hover_text(s.status_dismiss_notice)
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
                                                RichText::new(lang.update_available_title(&info.tag))
                                                    .strong()
                                                    .size(12.0)
                                                    .color(ui.visuals().hyperlink_color),
                                            )
                                            .frame(false)
                                            .small(),
                                        )
                                        .on_hover_text(s.status_update_tooltip);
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
                                        s.status_transfers
                                    } else if all_copy {
                                        s.status_copying
                                    } else if all_move {
                                        s.status_moving
                                    } else {
                                        s.status_transferring
                                    };
                                    let summary = lang.transfer_status_summary(verb, active, queued);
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
                                        (0.0, s.status_preparing.to_owned())
                                    };

                                    if status_transfer_indicator(
                                        ui,
                                        &summary,
                                        &progress_text,
                                        fraction,
                                        dark_mode,
                                        s.status_transfer_panel_tooltip,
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
        let lang = self.lang;
        let s = lang.strings();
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
                    ui.label(RichText::new(s.preview_title).size(11.0).weak());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("x").size(10.0))
                                    .frame(false)
                                    .small()
                                    .min_size(Vec2::new(18.0, 18.0)),
                            )
                            .on_hover_text(s.preview_close_tooltip)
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
                            .unwrap_or_else(|| s.kind_file.to_owned());
                        ui.label(RichText::new(lang.preview_loading_file(&name)).weak());
                    });
                } else if let Some(error) = &self.preview.error {
                    let error_color = ui.visuals().error_fg_color;
                    ui.label(
                        RichText::new(s.preview_error_title)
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

                    let size_text = lang.format_preview_size(data.size, data.is_dir);
                    ui.label(RichText::new(size_text).weak());
                    ui.label(
                        RichText::new(
                            lang.format_preview_modified(&format_modified(data.modified)),
                        )
                        .weak(),
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    match &data.content {
                        PreviewContent::Text { text, truncated } => {
                            if *truncated {
                                ui.label(
                                    RichText::new(s.preview_truncated_notice)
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
                                ui.label(RichText::new(s.preview_preparing_image).weak());
                            }
                        }
                        PreviewContent::Metadata => {
                            if data.is_dir {
                                ui.label(RichText::new(s.preview_folder_no_content).weak());
                            } else {
                                ui.label(RichText::new(s.preview_metadata_only).weak());
                            }
                        }
                    }
                } else if selection_count == 0 {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(s.preview_select_file).weak());
                    });
                } else if selection_count == 1 {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(s.preview_preparing).weak());
                    });
                } else {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(lang.preview_selected_count(selection_count)).weak(),
                        );
                        ui.add_space(4.0);
                        ui.label(RichText::new(s.preview_select_single).weak());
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

    pub(crate) fn open_properties(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if let Some(previous) = self.properties.take() {
            previous.cancel.store(true, AtomicOrdering::Relaxed);
            if let Sha256State::Computing { cancel } = previous.sha256 {
                cancel.store(true, AtomicOrdering::Relaxed);
            }
        }

        let request_id = self.next_properties_request_id;
        self.next_properties_request_id = self.next_properties_request_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let is_multi = paths.len() >= 2;

        self.properties = Some(PropertiesState {
            request_id,
            paths: paths.clone(),
            loading: true,
            data: None,
            multi: None,
            error: None,
            cancel: cancel.clone(),
            sha256: Sha256State::Idle,
        });
        if is_multi {
            fs_ops::spawn_load_multi_properties(
                self.ctx.clone(),
                self.fs_tx.clone(),
                request_id,
                paths,
                cancel,
            );
        } else {
            fs_ops::spawn_load_properties(
                self.ctx.clone(),
                self.fs_tx.clone(),
                request_id,
                paths[0].clone(),
                cancel,
            );
        }
    }

    pub(crate) fn start_properties_sha256(&mut self) {
        let Some(properties) = &mut self.properties else {
            return;
        };
        if properties.paths.len() != 1 {
            return;
        }
        if let Sha256State::Computing { cancel } = &properties.sha256 {
            cancel.store(true, AtomicOrdering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let request_id = properties.request_id;
        let path = properties.paths[0].clone();
        properties.sha256 = Sha256State::Computing {
            cancel: Arc::clone(&cancel),
        };
        fs_ops::spawn_compute_sha256(
            self.ctx.clone(),
            self.fs_tx.clone(),
            request_id,
            path,
            cancel,
        );
    }

    pub(crate) fn copy_text_with_notice(&mut self, text: &str, notice: &str) {
        match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text.to_owned())) {
            Ok(()) => self.set_notice(notice, false),
            Err(err) => self.set_error(format!("No se pudo copiar al portapapeles: {err}")),
        }
    }

    pub(crate) fn close_properties(&mut self) {
        if let Some(properties) = self.properties.take() {
            properties.cancel.store(true, AtomicOrdering::Relaxed);
            if let Sha256State::Computing { cancel } = properties.sha256 {
                cancel.store(true, AtomicOrdering::Relaxed);
            }
        }
    }

    pub(crate) fn reload_all_tabs_for_visibility(&mut self) {
        let reloads: Vec<(usize, PathBuf, String, bool)> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| {
                let path = tab.current_dir()?.to_path_buf();
                Some((index, path, tab.filter.clone(), tab.search.active))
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
            || !self.conflicts.is_empty()
            || self.defender_result.is_some()
            || self.close_confirmation.is_some()
            || self.bulk_rename.is_some()
            || self.extract_archive.is_some()
            || self.palette.is_some()
    }

    pub(crate) fn open_palette(&mut self) {
        let lang = self.lang;
        let s = lang.strings();
        let mut entries: Vec<PaletteEntry> = Vec::new();

        // 1. Pestañas abiertas
        for (idx, tab) in self.tabs.iter().enumerate() {
            let title = tab.title(lang);
            let sub = match &tab.location {
                TabLocation::Path(path) => path.display().to_string(),
                TabLocation::RecycleBin => s.trash_title.to_owned(),
                TabLocation::Archive {
                    archive_path,
                    inner_path,
                } => {
                    if inner_path.is_empty() {
                        archive_path.display().to_string()
                    } else {
                        format!("{}\\{}", archive_path.display(), inner_path.replace('/', "\\"))
                    }
                }
            };
            entries.push(PaletteEntry::new(
                title,
                sub,
                "",
                PaletteCategory::Tab,
                PaletteAction::SwitchTab(idx),
            ));
        }

        // 2. Unidades conectadas y de red
        for drive in &self.drives {
            let root = drive.path.display().to_string();
            let drive_code = root.trim_end_matches('\\');
            let title = if drive.label.trim().is_empty() {
                drive_code.to_owned()
            } else {
                format!("{} ({drive_code})", drive.label.trim())
            };
            entries.push(PaletteEntry::new(
                title,
                root,
                "",
                PaletteCategory::Drive,
                PaletteAction::Navigate(drive.path.clone()),
            ));
        }

        // 3. Acceso rápido, favoritos y Papelera
        for link in &self.quick_links {
            entries.push(PaletteEntry::new(
                crate::ui::sidebar::quick_link_label(link, lang),
                link.path.display().to_string(),
                "",
                PaletteCategory::QuickAccess,
                PaletteAction::Navigate(link.path.clone()),
            ));
        }
        for fav in &self.favorites {
            entries.push(PaletteEntry::new(
                fav.label.clone(),
                fav.path.display().to_string(),
                "",
                PaletteCategory::QuickAccess,
                PaletteAction::Navigate(fav.path.clone()),
            ));
        }
        entries.push(PaletteEntry::new(
            s.trash_title,
            s.trash_subtitle,
            "",
            PaletteCategory::QuickAccess,
            PaletteAction::OpenRecycleBin,
        ));

        // 4. Carpetas y archivos recientes (persistentes si está activado)
        for recent in self.recent_history.entries() {
            if !self.config.persist_recent_network
                && network::is_network_path(&recent.path, &self.remote_drives)
            {
                continue;
            }
            let name = recent
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| recent.path.display().to_string());
            let action = if recent.is_dir {
                PaletteAction::Navigate(recent.path.clone())
            } else {
                PaletteAction::OpenFile(recent.path.clone())
            };
            entries.push(PaletteEntry::new(
                name,
                recent.path.display().to_string(),
                "",
                PaletteCategory::Recent,
                action,
            ));
        }

        // 4b. Acciones contextuales e integraciones sobre la selección actual o carpeta actual
        let active_dir = self.active().current_dir().map(Path::to_path_buf);
        let selected_entries: Vec<(PathBuf, bool, bool)> = if !self.active().is_recycle_bin()
            && !self.active().is_archive()
        {
            let mut items: Vec<(PathBuf, bool, bool)> = self
                .active()
                .selected
                .iter()
                .map(|path| {
                    let entry = self
                        .active()
                        .entries
                        .iter()
                        .find(|e| same_path(&e.path, path));
                    let is_dir = entry.map_or_else(|| path.is_dir(), |e| e.is_dir);
                    let is_mpeg_ts = entry.is_some_and(|e| e.is_mpeg_ts);
                    (path.clone(), is_dir, is_mpeg_ts)
                })
                .collect();
            items.sort_by_key(|(p, _, _)| p.to_string_lossy().to_lowercase());
            items
        } else {
            Vec::new()
        };

        let target_subtitle = match selected_entries.as_slice() {
            [(path, _, _)] => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| path.display().to_string());
                format!("{} {name}", s.palette_target_prefix)
            }
            many if many.len() >= 2 => format!(
                "{} {}",
                s.palette_target_prefix,
                lang.count_elements(many.len())
            ),
            _ => format!(
                "{} {}",
                s.palette_target_prefix, s.palette_target_current_folder
            ),
        };

        let target_paths: Vec<PathBuf> = if !selected_entries.is_empty() {
            selected_entries.iter().map(|(p, _, _)| p.clone()).collect()
        } else {
            active_dir.iter().cloned().collect()
        };

        if !target_paths.is_empty() {
            let single_item = (selected_entries.len() == 1).then(|| &selected_entries[0]);
            let single_folder = single_item
                .filter(|(_, is_dir, _)| *is_dir)
                .map(|(p, _, _)| p.clone())
                .or_else(|| (selected_entries.is_empty()).then(|| active_dir.clone()).flatten());

            if let Some(folder) = &single_folder {
                entries.push(PaletteEntry::with_keywords(
                    s.open_new_tab,
                    &target_subtitle,
                    "abrir nueva pestana tab carpeta",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::OpenInNewTab(folder.clone()),
                ));
                entries.push(PaletteEntry::with_keywords(
                    s.open_new_window,
                    &target_subtitle,
                    "abrir nueva ventana window carpeta",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::OpenInNewWindow(folder.clone()),
                ));
                let is_pinned = self
                    .config
                    .favorites
                    .iter()
                    .any(|fav| same_path(fav, folder));
                entries.push(PaletteEntry::with_keywords(
                    if is_pinned { s.ctx_unpin } else { s.ctx_pin },
                    &target_subtitle,
                    "fijar desfijar pin unpin favorito",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::TogglePin(folder.clone()),
                ));
            }

            entries.push(PaletteEntry::with_keywords(
                s.ctx_copy_path,
                &target_subtitle,
                "copiar ruta path portapapeles clipboard",
                "Ctrl+Shift+C",
                PaletteCategory::Action,
                PaletteAction::CopyPath(target_paths.clone()),
            ));
            entries.push(PaletteEntry::with_keywords(
                s.ctx_copy_name,
                &target_subtitle,
                "copiar nombre solo name filename",
                "",
                PaletteCategory::Action,
                PaletteAction::CopyName(target_paths.clone()),
            ));
            entries.push(PaletteEntry::with_keywords(
                s.ctx_copy_unix_path,
                &target_subtitle,
                "copiar ruta unix wsl linux slash",
                "",
                PaletteCategory::Action,
                PaletteAction::CopyUnixPath(target_paths.clone()),
            ));
            entries.push(PaletteEntry::with_keywords(
                s.properties,
                &target_subtitle,
                "propiedades properties info tamano atributos",
                "Alt+Enter",
                PaletteCategory::Action,
                PaletteAction::OpenProperties(target_paths.clone()),
            ));

            if let Some((path, _, _)) = single_item {
                entries.push(PaletteEntry::with_keywords(
                    s.ctx_open_in_explorer,
                    &target_subtitle,
                    "explorador windows explorer revelar mostrar",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::OpenInExplorer {
                        path: path.clone(),
                        select: true,
                    },
                ));
            } else if let Some(dir) = &active_dir {
                entries.push(PaletteEntry::with_keywords(
                    s.ctx_open_in_explorer,
                    &target_subtitle,
                    "explorador windows explorer revelar mostrar",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::OpenInExplorer {
                        path: dir.clone(),
                        select: false,
                    },
                ));
            }

            // Calcular SHA-256 solo para exactamente 1 archivo (nunca carpetas ni selección múltiple)
            if let Some((file_path, false, _)) = single_item {
                entries.push(PaletteEntry::with_keywords(
                    s.props_sha256_compute,
                    &target_subtitle,
                    "sha256 sha hash checksum huella verificar",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::ComputeSha256(file_path.clone()),
                ));
            }

            // Integraciones contextuales en Ctrl+K
            let avail = &self.available_integrations;
            let wt_exe = avail.effective_windows_terminal().map(Path::to_path_buf);

            if let Some((path, is_dir, is_mpeg_ts)) = single_item {
                if !*is_dir && !*is_mpeg_ts && integrations::notepad_editable(path)
                    && let Some(exe) = avail.effective_notepad()
                {
                    let label = if avail.notepad_plus_plus.is_some() {
                        s.ctx_edit_notepad
                    } else {
                        s.ctx_edit_notepad_win
                    };
                    entries.push(PaletteEntry::with_keywords(
                        label,
                        &target_subtitle,
                        "notepad bloc notas editar texto",
                        "",
                        PaletteCategory::Action,
                        PaletteAction::RunIntegration(IntegrationAction::NotepadPlusPlus {
                            exe: exe.to_path_buf(),
                            file: path.clone(),
                        }),
                    ));
                }
                if let Some(exe) = &avail.vscode
                    && (*is_dir || (!*is_mpeg_ts && integrations::vscode_editable(path)))
                {
                    entries.push(PaletteEntry::with_keywords(
                        s.ctx_open_with_vscode,
                        &target_subtitle,
                        "vscode visual studio code editar",
                        "",
                        PaletteCategory::Action,
                        PaletteAction::RunIntegration(IntegrationAction::VsCode {
                            exe: exe.clone(),
                            target: path.clone(),
                        }),
                    ));
                }
                if !*is_dir && integrations::is_media(path, *is_mpeg_ts)
                    && let Some(exe) = &avail.vlc
                {
                    entries.push(PaletteEntry::with_keywords(
                        format!("VLC — {}", s.ctx_vlc_play),
                        &target_subtitle,
                        "vlc reproducir video audio media",
                        "",
                        PaletteCategory::Action,
                        PaletteAction::RunIntegration(IntegrationAction::VlcPlay {
                            exe: exe.clone(),
                            target: path.clone(),
                        }),
                    ));
                }
                if !*is_dir && integrations::is_archive(path)
                    && let Some(exe) = &avail.seven_zip_fm
                {
                    entries.push(PaletteEntry::with_keywords(
                        format!("7-Zip — {}", s.ctx_7z_open),
                        &target_subtitle,
                        "7zip 7z archivo descomprimir comprimir",
                        "",
                        PaletteCategory::Action,
                        PaletteAction::RunIntegration(IntegrationAction::SevenZipOpen {
                            exe: exe.clone(),
                            archive: path.clone(),
                        }),
                    ));
                }
            } else if let Some(dir) = &single_folder
                && let Some(exe) = &avail.vscode
            {
                entries.push(PaletteEntry::with_keywords(
                    s.ctx_open_with_vscode,
                    &target_subtitle,
                    "vscode visual studio code",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::RunIntegration(IntegrationAction::VsCode {
                        exe: exe.clone(),
                        target: dir.clone(),
                    }),
                ));
            }

            if let Some(exe) = &avail.windows_defender {
                entries.push(PaletteEntry::with_keywords(
                    s.ctx_defender_scan,
                    &target_subtitle,
                    "defender antivirus analizar escanear virus",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::RunIntegration(IntegrationAction::DefenderScan {
                        exe: exe.clone(),
                        paths: target_paths.clone(),
                    }),
                ));
            }

            if let Some(gdrive_target) = single_item
                .map(|(p, _, _)| p)
                .or(active_dir.as_ref())
                && avail.is_in_google_drive(gdrive_target)
            {
                entries.push(PaletteEntry::with_keywords(
                    s.ctx_gdrive_open,
                    &target_subtitle,
                    "google drive abrir nube",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::RunIntegration(IntegrationAction::GoogleDrive {
                        path: gdrive_target.clone(),
                        action: integrations::GoogleDriveAction::OpenInDrive,
                    }),
                ));
                entries.push(PaletteEntry::with_keywords(
                    s.ctx_gdrive_copy_link,
                    &target_subtitle,
                    "google drive copiar enlace link compartir",
                    "",
                    PaletteCategory::Action,
                    PaletteAction::RunIntegration(IntegrationAction::GoogleDrive {
                        path: gdrive_target.clone(),
                        action: integrations::GoogleDriveAction::CopyLink,
                    }),
                ));
            }

            let custom_target = if let Some((path, is_dir, _)) = selected_entries.first() {
                Some((path.as_path(), *is_dir, false, selected_entries.len() > 1))
            } else {
                active_dir
                    .as_deref()
                    .map(|dir| (dir, true, true, false))
            };
            if let Some((custom_path, custom_is_dir, is_background, is_multiple)) = custom_target {
                let custom_ctx = integrations::CustomTargetContext {
                    path: custom_path,
                    is_dir: custom_is_dir,
                    is_background,
                    is_multiple,
                };
                for custom in &avail.custom {
                    if custom.show_in_palette
                        && integrations::custom_integration_matches(custom, &custom_ctx)
                    {
                        let title = match custom.group.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
                            Some(group) => format!("{group} — {}", custom.name),
                            None => custom.name.clone(),
                        };
                        let keywords = format!(
                            "custom personalizada {} {}",
                            custom.name,
                            custom.group.as_deref().unwrap_or("")
                        );
                        entries.push(PaletteEntry::with_keywords(
                            title,
                            &target_subtitle,
                            &keywords,
                            "",
                            PaletteCategory::Action,
                            PaletteAction::RunIntegration(integrations::build_custom_action(
                                custom,
                                custom_path,
                                custom_is_dir,
                                wt_exe.clone(),
                            )),
                        ));
                    }
                }
            }
        }

        // 5. Opciones explícitas y comandos de la aplicación (sin toggles ambiguos)
        build_app_option_palette_entries(&mut entries, &self.config, lang);
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_toggle_preview,
            s.toolbar_preview,
            "vista previsualizacion preview panel lateral",
            "Alt+P",
            PaletteCategory::Option,
            PaletteAction::TogglePreview,
        ));
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_new_tab,
            "",
            "nueva pestana tab",
            "Ctrl+T",
            PaletteCategory::Action,
            PaletteAction::NewTab,
        ));
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_new_window,
            "",
            "nueva ventana window",
            "Ctrl+N",
            PaletteCategory::Action,
            PaletteAction::NewWindow,
        ));
        if self.available_integrations.terminal {
            for (title, keywords, shell) in [
                (
                    s.cmd_open,
                    "cmd cm command prompt consola terminal shell",
                    integrations::TerminalShell::Cmd,
                ),
                (
                    s.cmd_open_admin,
                    "cmd cm admin administrador elevado uac consola terminal shell",
                    integrations::TerminalShell::CmdAdmin,
                ),
                (
                    s.ps_open,
                    "powershell power powe ps terminal consola shell",
                    integrations::TerminalShell::PowerShell,
                ),
                (
                    s.ps_open_admin,
                    "powershell power powe ps admin administrador elevado uac terminal consola shell",
                    integrations::TerminalShell::PowerShellAdmin,
                ),
            ] {
                entries.push(PaletteEntry::with_keywords(
                    title,
                    &target_subtitle,
                    keywords,
                    "",
                    PaletteCategory::Action,
                    PaletteAction::OpenTerminal(shell),
                ));
            }
        }
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_connect_network,
            "",
            "red network smb unidad compartir",
            "",
            PaletteCategory::Action,
            PaletteAction::ConnectNetwork,
        ));
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_reload,
            "",
            "actualizar recargar refrescar reload refresh",
            "F5",
            PaletteCategory::Action,
            PaletteAction::Reload,
        ));
        if self.active().current_dir().is_some() {
            entries.push(PaletteEntry::with_keywords(
                s.palette_act_new_text_file,
                "",
                "nuevo archivo texto crear file txt notas",
                "",
                PaletteCategory::Action,
                PaletteAction::NewTextFile,
            ));
            entries.push(PaletteEntry::with_keywords(
                s.palette_act_new_folder,
                "",
                "nueva carpeta crear folder mkdir",
                "Ctrl+Shift+N",
                PaletteCategory::Action,
                PaletteAction::NewFolder,
            ));
        }
        let sort_options = [
            (s.palette_act_sort_name, "ordenar nombre sort name", SortColumn::Name),
            (s.palette_act_sort_size, "ordenar tamano size", SortColumn::Size),
            (s.palette_act_sort_modified, "ordenar fecha modificacion date modified", SortColumn::Modified),
            (s.palette_act_sort_created, "ordenar fecha creacion date created", SortColumn::Created),
            (s.palette_act_sort_kind, "ordenar tipo extension kind type", SortColumn::Kind),
        ];
        for (label, keywords, column) in sort_options {
            let tab = self.active();
            let applicable = if tab.is_recycle_bin() {
                matches!(column, SortColumn::Name | SortColumn::Size)
            } else if tab.is_archive() {
                matches!(column, SortColumn::Name | SortColumn::Size | SortColumn::Modified)
            } else {
                true
            };
            if applicable {
                entries.push(PaletteEntry::with_keywords(
                    label, "", keywords, "", PaletteCategory::Action, PaletteAction::SortBy(column),
                ));
            }
        }
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_settings,
            "",
            "ajustes configuracion opciones preferencias settings",
            "",
            PaletteCategory::Option,
            PaletteAction::OpenSettings(None),
        ));
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_settings_language,
            s.toolbar_settings,
            "ajustes idioma lenguaje settings language",
            "",
            PaletteCategory::Option,
            PaletteAction::OpenSettings(Some(SettingsSection::Appearance)),
        ));
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_empty_trash,
            s.trash_title,
            "vaciar papelera trash recycle bin",
            "",
            PaletteCategory::Action,
            PaletteAction::EmptyTrash,
        ));

        if let Some(action) = self.undo_history.peek_undo() {
            entries.push(PaletteEntry::with_keywords(
                s.palette_act_undo,
                self.lang
                    .undo_action_description(action.kind(), action.item_count()),
                "deshacer undo revertir ctrl+z",
                "Ctrl+Z",
                PaletteCategory::Action,
                PaletteAction::Undo,
            ));
        }
        if let Some(action) = self.undo_history.peek_redo()
            && action.can_redo()
        {
            entries.push(PaletteEntry::with_keywords(
                s.palette_act_redo,
                self.lang
                    .undo_action_description(action.kind(), action.item_count()),
                "rehacer redo repetir ctrl+y",
                "Ctrl+Y",
                PaletteCategory::Action,
                PaletteAction::Redo,
            ));
        }

        self.palette = Some(PaletteState::new(entries));
    }

    pub(crate) fn execute_palette_action(&mut self, action: PaletteAction) {
        match action {
            PaletteAction::SwitchTab(idx) => {
                if idx < self.tabs.len() {
                    self.active_tab = idx;
                }
            }
            PaletteAction::Navigate(path) => self.navigate_active(path),
            PaletteAction::OpenFile(path) => self.open_entry(path, false),
            PaletteAction::OpenRecycleBin => {
                let index = self.active_tab;
                self.load_tab_location(index, TabLocation::RecycleBin, true);
            }
            PaletteAction::SetTheme(theme) => {
                if self.config.theme != theme {
                    self.config.theme = theme;
                    if theme == ThemeMode::System {
                        let ctx = self.ctx.clone();
                        let tx = self.fs_tx.clone();
                        std::thread::spawn(move || {
                            let dark = detect_system_dark();
                            let _ = tx.send(FsMessage::SystemThemeRead { dark });
                            ctx.request_repaint();
                        });
                    }
                    self.dark_mode = effective_dark(self.config.theme, self.system_dark);
                    apply_theme(&self.ctx, self.dark_mode);
                    crate::win_frame::apply_dark_mode(self.window_hwnd, self.dark_mode);
                    self.config.save_async();
                }
            }
            PaletteAction::SetViewMode(mode) => {
                if self.config.view_mode != mode {
                    self.config.view_mode = mode;
                    self.thumbnails.cancel_pending();
                    self.config.save_async();
                }
            }
            PaletteAction::SetShowHidden(show) => {
                if self.config.show_hidden != show {
                    self.config.show_hidden = show;
                    self.config.save_async();
                    for i in 0..self.tabs.len() {
                        self.reload_tab(i);
                    }
                }
            }
            PaletteAction::SetShowExtensions(show) => {
                let hide_known = !show;
                if self.config.hide_known_extensions != hide_known {
                    self.config.hide_known_extensions = hide_known;
                    self.config.save_async();
                }
            }
            PaletteAction::SetPersistRecent(enabled) => {
                if self.config.persist_recent != enabled {
                    self.config.persist_recent = enabled;
                    if enabled {
                        recent::save_recent_async(
                            self.recent_history.clone(),
                            self.config.recent_retention,
                        );
                    }
                    self.config.save_async();
                }
            }
            PaletteAction::SetPersistRecentNetwork(include) => {
                if self.config.persist_recent_network != include {
                    self.config.persist_recent_network = include;
                    if !include {
                        self.recent_history.retain_local_only(&self.remote_drives);
                    }
                    if self.config.persist_recent {
                        recent::save_recent_async(
                            self.recent_history.clone(),
                            self.config.recent_retention,
                        );
                    }
                    self.config.save_async();
                }
            }
            PaletteAction::SetUseWindowsTerminal(enabled) => {
                if self.config.integrations.use_windows_terminal != enabled {
                    self.config.integrations.use_windows_terminal = enabled;
                    self.refresh_available_integrations();
                    self.config.save_async();
                }
            }
            PaletteAction::TogglePreview => self.toggle_preview(),
            PaletteAction::NewTab => self.new_tab(),
            PaletteAction::NewWindow => {
                let path = self
                    .active()
                    .current_dir()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| self.home_dir.clone());
                fs_ops::spawn_new_window(self.ctx.clone(), self.fs_tx.clone(), path, None);
            }
            PaletteAction::OpenTerminal(shell) => {
                let dir = self
                    .active()
                    .current_dir()
                    .map(Path::to_path_buf)
                    .or_else(|| {
                        self.active()
                            .archive_location()
                            .and_then(|(arch, _)| arch.parent().map(Path::to_path_buf))
                    })
                    .unwrap_or_else(|| self.home_dir.clone());
                let wt_exe = self
                    .available_integrations
                    .effective_windows_terminal()
                    .map(Path::to_path_buf);
                self.run_integration_action(IntegrationAction::Terminal { dir, shell, wt_exe });
            }
            PaletteAction::OpenInNewTab(path) => self.open_new_tab(path),
            PaletteAction::OpenInNewWindow(path) => {
                fs_ops::spawn_new_window(self.ctx.clone(), self.fs_tx.clone(), path, None);
            }
            PaletteAction::TogglePin(path) => self.toggle_pin(path),
            PaletteAction::CopyPath(paths) => self.copy_paths_text(paths),
            PaletteAction::CopyName(paths) => {
                let text = paths
                    .iter()
                    .map(|p| {
                        p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| p.display().to_string())
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let notice = self.lang.strings().ctx_copy_name;
                self.copy_text_with_notice(&text, notice);
            }
            PaletteAction::CopyUnixPath(paths) => {
                let text = paths
                    .iter()
                    .map(|p| integrations::to_unix_wsl_path(p))
                    .collect::<Vec<_>>()
                    .join("\n");
                let notice = self.lang.strings().ctx_copy_unix_path;
                self.copy_text_with_notice(&text, notice);
            }
            PaletteAction::OpenProperties(paths) => self.open_properties(paths),
            PaletteAction::OpenInExplorer { path, select } => {
                self.spawn_open_in_explorer(path, select);
            }
            PaletteAction::ComputeSha256(path) => {
                self.open_properties(vec![path]);
                self.start_properties_sha256();
            }
            PaletteAction::RunIntegration(action) => self.run_integration_action(action),
            PaletteAction::ConnectNetwork => self.open_network_dialog(),
            PaletteAction::Undo => self.undo_last(),
            PaletteAction::Redo => self.redo_last(),
            PaletteAction::Reload => self.reload_active(),
            PaletteAction::ReloadConfig => self.spawn_reload_config(),
            PaletteAction::OpenConfigToml => self.spawn_open_config_toml(),
            PaletteAction::ClearRecent => self.clear_recent_history(),
            PaletteAction::ResetColumnWidths => {
                self.config.column_widths.reset();
                self.config.save_async();
                self.set_notice(self.lang.strings().notice_column_widths_reset, false);
            }
            PaletteAction::NewTextFile => {
                if let Some(parent) = self.active().current_dir().map(Path::to_path_buf) {
                    self.open_new_notepad_file_dialog(parent);
                }
            }
            PaletteAction::NewFolder => {
                if let Some(parent) = self.active().current_dir().map(Path::to_path_buf) {
                    self.open_new_folder_dialog(parent);
                }
            }
            PaletteAction::SortBy(column) => {
                use crate::state::tab::{ArchiveSortColumn, TrashSortColumn};
                let tab = self.active_mut();
                if tab.is_recycle_bin() {
                    match column {
                        SortColumn::Name => tab.set_trash_sort(TrashSortColumn::Name),
                        SortColumn::Size => tab.set_trash_sort(TrashSortColumn::Size),
                        _ => {}
                    }
                } else if tab.is_archive() {
                    match column {
                        SortColumn::Name => tab.set_archive_sort(ArchiveSortColumn::Name),
                        SortColumn::Size => tab.set_archive_sort(ArchiveSortColumn::Size),
                        SortColumn::Modified => tab.set_archive_sort(ArchiveSortColumn::Modified),
                        _ => {}
                    }
                } else {
                    tab.set_sort(column);
                }
            }
            PaletteAction::OpenSettings(section) => {
                if let Some(sec) = section {
                    self.settings_section = sec;
                }
                self.open_settings();
            }
            PaletteAction::CheckUpdates => {
                self.settings_section = SettingsSection::Updates;
                self.open_settings();
                if !updater::is_packaged_msix() {
                    self.start_update_check(false);
                }
            }
            PaletteAction::EmptyTrash => {
                self.dialog = Some(Dialog::ConfirmTrashEmpty { count: 0 });
            }
        }
    }

    fn handle_close_request(&mut self) {
        if !self.ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        if self.update_close_allowed {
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
        let lang = self.lang;

        let spawned = std::thread::Builder::new()
            .name("yex-background-close".to_owned())
            .spawn(move || {
                while in_flight.load(AtomicOrdering::Acquire) > 0 {
                    std::thread::sleep(Duration::from_millis(100));
                }

                let total = total.load(AtomicOrdering::Relaxed);
                let failures = failures.load(AtomicOrdering::Relaxed);
                let moving = mode == TransferMode::Move;
                let s = lang.strings();
                let title = if failures > 0 {
                    if moving {
                        s.bg_move_error_title
                    } else {
                        s.bg_copy_error_title
                    }
                } else if moving {
                    s.bg_move_done_title
                } else {
                    s.bg_copy_done_title
                };
                let body = if total <= 1 {
                    if failures > 0 {
                        s.bg_transfer_error_body.to_owned()
                    } else {
                        s.bg_transfer_done_body.to_owned()
                    }
                } else if failures > 0 {
                    lang.bg_transfer_multi_error(failures, total)
                } else {
                    lang.bg_transfer_multi_done(total)
                };

                crate::taskbar::notify_native(hwnd, title, &body, failures > 0);
                std::thread::sleep(Duration::from_secs(5));
                std::process::exit(0);
            });

        if spawned.is_err() {
            self.set_error(self.lang.strings().notice_bg_close_failed);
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
        if self.config.persist_recent {
            recent::save_recent_blocking(self.recent_history.clone(), self.config.recent_retention);
        }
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
            .filter_map(|tab| tab.current_dir())
            .filter(|dir| seen.insert(dir.to_string_lossy().to_lowercase()))
            .map(Path::to_path_buf)
            .collect();
        self.config.save_blocking();
    }

    pub(crate) fn visibility_options(&self) -> VisibilityOptions {
        VisibilityOptions {
            show_hidden: self.config.show_hidden,
            show_system: self.config.show_system,
        }
    }

    fn poll_native_drop_state(&mut self) {
        let now = Instant::now();
        let (pending_drops, spring_tab, spring_remaining, hover_snapshot) = {
            let mut state = match self.drop_target_state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            let pending_drops = state.drain_drops();
            let (spring_tab, spring_remaining) = state.take_spring_loaded_tab(now);
            state.begin_frame(self.ctx.pixels_per_point());
            let hover_snapshot = state.hover_snapshot();
            (
                pending_drops,
                spring_tab,
                spring_remaining,
                hover_snapshot,
            )
        };

        for pending in pending_drops {
            match pending {
                native_dnd::PendingDrop::Files {
                    paths,
                    target_dir,
                    copy,
                } => self.drop_paths(paths, target_dir, copy, false),
                native_dnd::PendingDrop::Trash { paths } => self.delete_paths(paths, false),
                native_dnd::PendingDrop::Virtual {
                    marshaled,
                    target_dir,
                } => native_dnd::spawn_extract_virtual_drop(
                    self.ctx.clone(),
                    self.fs_tx.clone(),
                    marshaled,
                    target_dir,
                ),
            }
        }

        if let Some(tab_index) = spring_tab
            && tab_index < self.tabs.len()
            && tab_index != self.active_tab
        {
            self.active_tab = tab_index;
            self.thumbnails.cancel_pending();
            self.sync_preview();
            self.sync_file_watcher();
        }
        if let Some(remaining) = spring_remaining {
            self.ctx.request_repaint_after(remaining);
        }
        self.dnd_hover_snapshot = hover_snapshot;
    }

    fn start_pending_native_drag(&mut self) {
        if let Some(paths) = self.pending_native_drag.take()
            && !paths.is_empty()
            && !self.native_drag_active
        {
            self.native_drag_active = true;
            self.native_drag_candidate = None;
            if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                tab.marquee = None;
            }
            egui::DragAndDrop::clear_payload(&self.ctx);
            if let Err(err) = native_dnd::start_native_drag(&paths, self.dark_mode) {
                self.set_error(format!("No se pudo iniciar el arrastre nativo: {err}"));
            }
            self.native_drag_active = false;
            self.resync_pointer_release = true;
            self.ctx.request_repaint();
        }
        if !self.ctx.input(|input| input.pointer.primary_down()) {
            self.native_drag_candidate = None;
        }
    }
}

impl eframe::App for YexApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        #[cfg(feature = "hidden-qa")]
        crate::hidden_qa::feed(ctx, input, &mut self.qa_snapshot);

        if self.resync_pointer_release {
            self.resync_pointer_release = false;
            let pos = input
                .events
                .iter()
                .rev()
                .find_map(|event| match event {
                    egui::Event::PointerButton { pos, .. } => Some(*pos),
                    egui::Event::PointerMoved(pos) => Some(*pos),
                    _ => None,
                })
                .unwrap_or(egui::Pos2::ZERO);
            let last_pointer_event = input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton { pos, .. } => Some(Some(*pos)),
                egui::Event::PointerMoved(pos) => Some(Some(*pos)),
                egui::Event::PointerGone => Some(None),
                _ => None,
            });
            let pointer_outside = match last_pointer_event {
                Some(Some(last_pos)) => input
                    .screen_rect
                    .is_some_and(|rect| !rect.contains(last_pos)),
                Some(None) => true,
                None => ctx.input(|state| {
                    let Some(last_pos) = state.pointer.latest_pos() else {
                        return true;
                    };
                    !state.content_rect().contains(last_pos)
                }),
            };
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            if pointer_outside {
                input.events.push(egui::Event::PointerGone);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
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

        self.poll_native_drop_state();
        let overlay_before = self.overlay_open();
        self.poll_search_messages();
        self.poll_preview_messages();
        self.poll_integration_messages();
        self.poll_update_messages();
        self.poll_trash_bin_messages();
        self.poll_archive_messages();
        self.thumbnails.poll(&self.ctx);
        self.poll_file_watcher();
        self.poll_network_active_tab(ui.ctx());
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
            self.show_bulk_rename();
            self.show_extract_archive();
            self.show_palette();
        }
        self.show_close_confirmation();
        self.start_pending_native_drag();
        if overlay_before && !self.overlay_open() {
            self.restore_view_focus();
        }
        self.sync_file_watcher();
        #[cfg(feature = "hidden-qa")]
        if let Some(revision) = self.qa_snapshot.take() {
            crate::hidden_qa::publish(self, revision);
        }
        self.startup_profiler.mark_first_frame();
        if !self.deferred_startup_done {
            self.deferred_startup_done = true;
            self.run_deferred_startup();
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.content_bg().to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_session();
        native_clipboard::flush_on_exit();
    }
}

/// Variantes heredadas del arrastre interno que se conservan en `TabAction`
/// por compatibilidad de la API interna; el arrastre nativo ya no las produce.
#[allow(dead_code)]
fn retained_tab_drop_action_variants() -> [TabAction; 2] {
    [
        TabAction::Drop {
            source_tab_id: 0,
            paths: Vec::new(),
            target_dir: PathBuf::new(),
            copy: false,
        },
        TabAction::ExternalDrop {
            paths: Vec::new(),
            target_dir: PathBuf::new(),
            copy: false,
        },
    ]
}

fn load_app_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let image = image::load_from_memory(include_bytes!("../assets/yex.ico")).ok()?;
    let resized = image.resize_exact(40, 40, image::imageops::FilterType::Lanczos3);
    let rgba = resized.into_rgba8();
    let (width, height) = rgba.dimensions();
    let color_image = egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    );
    Some(ctx.load_texture("yex_titlebar_icon", color_image, egui::TextureOptions::LINEAR))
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    General,
    Update,
}

#[derive(Debug)]
pub(crate) struct Notice {
    pub(crate) text: String,
    pub(crate) is_error: bool,
    pub(crate) kind: NoticeKind,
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
    tooltip: &str,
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
        .on_hover_text(tooltip)
}

pub(crate) fn build_app_option_palette_entries(
    entries: &mut Vec<PaletteEntry>,
    config: &Config,
    lang: Lang,
) {
    let s = lang.strings();
    let sub = |base: &str, active: bool| -> String {
        if active {
            format!("{base} ({})", s.palette_current)
        } else {
            base.to_owned()
        }
    };

    // Tema: Claro / Oscuro / Sistema
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_theme_light,
        sub(s.settings_tab_appearance, config.theme == ThemeMode::Light),
        "tema claro light theme mode apariencia color",
        "",
        PaletteCategory::Option,
        PaletteAction::SetTheme(ThemeMode::Light),
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_theme_dark,
        sub(s.settings_tab_appearance, config.theme == ThemeMode::Dark),
        "tema oscuro dark theme mode apariencia color",
        "",
        PaletteCategory::Option,
        PaletteAction::SetTheme(ThemeMode::Dark),
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_theme_system,
        sub(s.settings_tab_appearance, config.theme == ThemeMode::System),
        "tema sistema system theme mode auto apariencia color",
        "",
        PaletteCategory::Option,
        PaletteAction::SetTheme(ThemeMode::System),
    ));

    // Vistas: Detalles / Lista / Iconos pequeños / Iconos grandes / Iconos gigantes
    for (mode, title, keywords) in [
        (
            ViewMode::Details,
            s.palette_act_view_details,
            "vista detalles tabla details view table",
        ),
        (
            ViewMode::List,
            s.palette_act_view_list,
            "vista lista list view columnas",
        ),
        (
            ViewMode::SmallIcons,
            s.palette_act_view_small_icons,
            "vista iconos pequeños small icons cuadricula",
        ),
        (
            ViewMode::LargeIcons,
            s.palette_act_view_large_icons,
            "vista iconos grandes cuadricula miniaturas grid large icons thumbnails",
        ),
        (
            ViewMode::GiantIcons,
            s.palette_act_view_giant_icons,
            "vista iconos gigantes extra grandes miniaturas giant extra large icons thumbnails",
        ),
    ] {
        entries.push(PaletteEntry::with_keywords(
            title,
            sub(s.toolbar_view_mode, config.view_mode == mode),
            keywords,
            "",
            PaletteCategory::Option,
            PaletteAction::SetViewMode(mode),
        ));
    }

    // Mostrar / Ocultar archivos ocultos
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_show_hidden,
        sub(s.settings_tab_files, config.show_hidden),
        "mostrar archivos ocultos show hidden files",
        "",
        PaletteCategory::Option,
        PaletteAction::SetShowHidden(true),
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_hide_hidden,
        sub(s.settings_tab_files, !config.show_hidden),
        "ocultar archivos ocultos hide hidden files",
        "",
        PaletteCategory::Option,
        PaletteAction::SetShowHidden(false),
    ));

    // Mostrar / Ocultar extensiones de archivo
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_show_extensions,
        sub(s.settings_tab_files, !config.hide_known_extensions),
        "mostrar extensiones archivo show file extensions",
        "",
        PaletteCategory::Option,
        PaletteAction::SetShowExtensions(true),
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_hide_extensions,
        sub(s.settings_tab_files, config.hide_known_extensions),
        "ocultar extensiones archivo hide file extensions",
        "",
        PaletteCategory::Option,
        PaletteAction::SetShowExtensions(false),
    ));

    // Historial reciente: Activar / Desactivar
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_recent_enable,
        sub(s.settings_tab_files, config.persist_recent),
        "historial reciente activar enable recent history",
        "",
        PaletteCategory::Option,
        PaletteAction::SetPersistRecent(true),
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_recent_disable,
        sub(s.settings_tab_files, !config.persist_recent),
        "historial reciente desactivar disable recent history",
        "",
        PaletteCategory::Option,
        PaletteAction::SetPersistRecent(false),
    ));

    // Rutas de red en recientes: Incluir / Excluir
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_recent_network_include,
        sub(s.settings_tab_files, config.persist_recent_network),
        "rutas red recientes incluir include network unc recent",
        "",
        PaletteCategory::Option,
        PaletteAction::SetPersistRecentNetwork(true),
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_recent_network_exclude,
        sub(s.settings_tab_files, !config.persist_recent_network),
        "rutas red recientes excluir exclude network unc recent",
        "",
        PaletteCategory::Option,
        PaletteAction::SetPersistRecentNetwork(false),
    ));

    // Windows Terminal (wt.exe): Activar / Desactivar
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_wt_enable,
        sub(
            s.settings_tab_integrations,
            config.integrations.use_windows_terminal,
        ),
        "windows terminal wt.exe activar enable consola",
        "",
        PaletteCategory::Option,
        PaletteAction::SetUseWindowsTerminal(true),
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_wt_disable,
        sub(
            s.settings_tab_integrations,
            !config.integrations.use_windows_terminal,
        ),
        "windows terminal wt.exe desactivar disable consola",
        "",
        PaletteCategory::Option,
        PaletteAction::SetUseWindowsTerminal(false),
    ));

    // Accesos directos a las 5 secciones de Ajustes
    for (title, keywords, section) in [
        (
            s.palette_act_settings_appearance,
            "ajustes apariencia tema vista idioma settings appearance theme",
            SettingsSection::Appearance,
        ),
        (
            s.palette_act_settings_files,
            "ajustes archivos vistas columnas ocultos settings files views",
            SettingsSection::Files,
        ),
        (
            s.palette_act_settings_integrations,
            "ajustes integraciones programas explorador predeterminado settings integrations",
            SettingsSection::Integrations,
        ),
        (
            s.palette_act_settings_quick_access,
            "ajustes accesos rapidos fijados barra lateral settings quick access",
            SettingsSection::QuickAccess,
        ),
        (
            s.palette_act_settings_updates,
            "ajustes actualizaciones version settings updates",
            SettingsSection::Updates,
        ),
    ] {
        entries.push(PaletteEntry::with_keywords(
            title,
            s.toolbar_settings,
            keywords,
            "",
            PaletteCategory::Option,
            PaletteAction::OpenSettings(Some(section)),
        ));
    }

    // Nuevas acciones rápidas
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_reload_config,
        "config.toml",
        "recargar configuracion config.toml reload config",
        "",
        PaletteCategory::Action,
        PaletteAction::ReloadConfig,
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_open_config,
        "config.toml",
        "abrir configuracion config.toml open edit config",
        "",
        PaletteCategory::Action,
        PaletteAction::OpenConfigToml,
    ));
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_clear_recent,
        s.settings_tab_files,
        "limpiar borrar historial recientes clear recent history",
        "",
        PaletteCategory::Action,
        PaletteAction::ClearRecent,
    ));
    if config.view_mode == ViewMode::Details {
        entries.push(PaletteEntry::with_keywords(
            s.palette_act_reset_column_widths,
            s.view_details,
            "restablecer anchos columnas detalles reset column widths",
            "",
            PaletteCategory::Action,
            PaletteAction::ResetColumnWidths,
        ));
    }
    entries.push(PaletteEntry::with_keywords(
        s.palette_act_check_updates,
        s.settings_tab_updates,
        "comprobar buscar actualizaciones ahora check updates now version",
        "",
        PaletteCategory::Action,
        PaletteAction::CheckUpdates,
    ));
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
            is_mpeg_ts: false,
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
        assert!(!entry_integrations_visible(&folder, &vlc));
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
            is_mpeg_ts: false,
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

    #[test]
    fn clear_selection_empties_selected_items_and_anchor() {
        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.entries = vec![EntryInfo {
            name: "a.txt".to_owned(),
            name_lower: "a.txt".to_owned(),
            path: PathBuf::from(r"C:\root\a.txt"),
            is_dir: false,
            size: 10,
            created: None,
            modified: None,
            is_mpeg_ts: false,
            relative_location: None,
        }];
        tab.rebuild_order();
        tab.rebuild_visible();
        tab.select_row(0, Modifiers::NONE);
        assert_eq!(tab.selected_paths().len(), 1);

        tab.clear_selection();
        assert!(tab.selected_paths().is_empty());
        assert!(tab.anchor.is_none());
    }

    #[test]
    fn palette_contains_explicit_state_commands_and_new_actions() {
        let mut cfg = Config {
            view_mode: ViewMode::Details,
            show_hidden: true,
            theme: ThemeMode::Dark,
            ..Default::default()
        };
        let mut entries = Vec::new();
        build_app_option_palette_entries(&mut entries, &cfg, Lang::Es);

        let has = |target: PaletteAction| entries.iter().any(|e| e.action == target);
        assert!(has(PaletteAction::SetShowHidden(true)));
        assert!(has(PaletteAction::SetShowHidden(false)));
        assert!(has(PaletteAction::SetShowExtensions(true)));
        assert!(has(PaletteAction::SetShowExtensions(false)));
        assert!(has(PaletteAction::SetTheme(ThemeMode::Light)));
        assert!(has(PaletteAction::SetTheme(ThemeMode::Dark)));
        assert!(has(PaletteAction::SetTheme(ThemeMode::System)));
        for mode in ViewMode::ALL {
            assert!(has(PaletteAction::SetViewMode(mode)));
        }
        assert!(has(PaletteAction::SetPersistRecent(true)));
        assert!(has(PaletteAction::SetPersistRecent(false)));
        assert!(has(PaletteAction::SetPersistRecentNetwork(true)));
        assert!(has(PaletteAction::SetPersistRecentNetwork(false)));
        assert!(has(PaletteAction::SetUseWindowsTerminal(true)));
        assert!(has(PaletteAction::SetUseWindowsTerminal(false)));

        // Accesos directos a las 5 secciones de Ajustes.
        for section in [
            SettingsSection::Appearance,
            SettingsSection::Files,
            SettingsSection::Integrations,
            SettingsSection::QuickAccess,
            SettingsSection::Updates,
        ] {
            assert!(has(PaletteAction::OpenSettings(Some(section))));
        }

        // Nuevas acciones rápidas.
        assert!(has(PaletteAction::ReloadConfig));
        assert!(has(PaletteAction::OpenConfigToml));
        assert!(has(PaletteAction::ClearRecent));
        assert!(has(PaletteAction::ResetColumnWidths));
        assert!(has(PaletteAction::CheckUpdates));

        // La opción activa incluye la marca `(actual)` en el subtítulo.
        let active_theme = entries
            .iter()
            .find(|e| e.action == PaletteAction::SetTheme(ThemeMode::Dark))
            .expect("tema oscuro");
        assert!(active_theme.subtitle.contains("(actual)"));
        let inactive_theme = entries
            .iter()
            .find(|e| e.action == PaletteAction::SetTheme(ThemeMode::Light))
            .expect("tema claro");
        assert!(!inactive_theme.subtitle.contains("(actual)"));

        // Restablecer anchos de columnas solo aparece en vista Detalles.
        cfg.view_mode = ViewMode::LargeIcons;
        let mut icon_entries = Vec::new();
        build_app_option_palette_entries(&mut icon_entries, &cfg, Lang::Es);
        assert!(
            !icon_entries
                .iter()
                .any(|e| e.action == PaletteAction::ResetColumnWidths)
        );
    }

    fn test_app(tab: Tab) -> YexApp {
        let (fs_tx, fs_rx) = mpsc::channel();
        let (search_tx, search_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();
        let (integration_tx, integration_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel();
        let (trash_bin_tx, trash_bin_rx) = mpsc::channel();
        let (archive_tx, archive_rx) = mpsc::channel();
        YexApp {
            #[cfg(feature = "hidden-qa")]
            qa_snapshot: None,
            home_dir: PathBuf::from(r"C:\"),
            ctx: egui::Context::default(),
            config: Config::default(),
            tabs: vec![tab],
            active_tab: 0,
            next_tab_id: 2,
            next_request_id: 1,
            fs_tx,
            fs_rx,
            drives: Vec::new(),
            remote_drives: HashSet::new(),
            drives_loading: false,
            drives_generation: 0,
            drives_refresh_in_flight: HashSet::new(),
            file_watcher: None,
            network_poll_last: None,
            native_paste_down: false,
            native_drag_active: false,
            drop_target_state: Arc::new(Mutex::new(native_dnd::DropTargetState::new())),
            _drop_target_guard: None,
            deferred_startup_done: true,
            startup_initial_tab_id: None,
            startup_profiler: StartupProfiler::disabled(),
            native_drag_candidate: None,
            pending_native_drag: None,
            resync_pointer_release: false,
            dnd_hover_snapshot: native_dnd::DragHoverSnapshot::default(),
            dragging_tab: None,
            tab_drag_delta: 0.0,
            quick_links: Vec::new(),
            favorites: Vec::new(),
            notice: None,
            dark_mode: true,
            system_dark: true,
            system_lang: Lang::Es,
            lang: Lang::Es,
            settings_open: false,
            settings_section: SettingsSection::default(),
            default_explorer_enabled: false,
            default_explorer_busy: false,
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
            window_hwnd: 0,
            titlebar_hit_test: None,
            app_icon: None,
            background_close: false,
            close_when_operation_ends: false,
            transfer_active: Vec::new(),
            transfer_queue: VecDeque::new(),
            transfer_panel_minimized: false,
            undo_history: UndoHistory::new(),
            undo_in_progress: false,
            restore_pending: false,
            update_tx,
            update_rx,
            update_status: UpdateStatus::Idle,
            update_info: None,
            update_dialog_open: false,
            update_close_allowed: false,
            trash_busy: false,
            trash_bin_tx,
            trash_bin_rx,
            archive_busy: false,
            archive_tx,
            archive_rx,
            bulk_rename: None,
            extract_archive: None,
            palette: None,
            recent_history: RecentHistory::default(),
            cached_wt_exe: None,
            cached_gdrive_roots: Vec::new(),
            transfer_registry: Arc::new(Mutex::new(Vec::new())),
            taskbar_monitor_running: Arc::new(AtomicBool::new(false)),
            transfers_in_flight: Arc::new(AtomicUsize::new(0)),
            batch_total: Arc::new(AtomicUsize::new(0)),
            batch_failures: Arc::new(AtomicUsize::new(0)),
            ui_suspended: Arc::new(AtomicBool::new(false)),
        }
    }

    fn entry_at(path: &Path) -> EntryInfo {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        EntryInfo {
            name_lower: name.to_lowercase(),
            name,
            path: path.to_path_buf(),
            is_dir: false,
            size: 0,
            created: None,
            modified: None,
            is_mpeg_ts: false,
            relative_location: None,
        }
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("reloj del sistema")
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "yex_app_test_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        std::fs::create_dir_all(&path).expect("crear carpeta temporal");
        path
    }

    fn key_event(key: Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn key_event_with_modifiers(key: Key, pressed: bool, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn run_dialog_frame(app: &mut YexApp, events: Vec<egui::Event>) {
        let ctx = app.ctx.clone();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1000.0, 650.0),
                )),
                events,
                ..Default::default()
            },
            |_ui| {
                app.show_dialog();
            },
        );
        output.textures_delta.clear();
    }

    #[test]
    fn address_existing_file_in_same_folder_clears_filter_and_selects_file() {
        let parent = PathBuf::from(r"C:\root");
        let target = parent.join("notas.md");
        let other = parent.join("otro.txt");
        let mut tab = Tab::new(1, parent.clone());
        tab.set_entries(vec![entry_at(&other), entry_at(&target)]);
        tab.filter = "zzz".to_owned();
        tab.apply_filter();
        tab.set_search_active(true);
        assert!(tab.visible.is_empty());

        let mut app = test_app(tab);
        app.prepare_existing_file_address(0, &target, &parent);

        let tab = &app.tabs[0];
        assert!(!tab.search.active);
        assert!(tab.filter.is_empty());
        assert!(tab.filter_lower.is_empty());
        assert!(tab.filter_glob.is_none());
        assert_eq!(tab.visible.len(), 2);
        assert!(tab.selected.contains(&target));
        assert!(tab.scroll_to_selected);
        assert!(tab.pending_select.is_none());
        assert_eq!(tab.path_input, tab.location.display_input());
    }

    #[test]
    fn address_existing_file_missing_from_entries_keeps_selection_intact() {
        let parent = PathBuf::from(r"C:\root");
        let hidden = parent.join("oculto.txt");
        let visible = parent.join("visible.txt");
        let mut tab = Tab::new(1, parent.clone());
        tab.set_entries(vec![entry_at(&visible)]);

        let mut app = test_app(tab);
        app.prepare_existing_file_address(0, &hidden, &parent);

        let tab = &app.tabs[0];
        assert!(!tab.selected.contains(&hidden));
        assert!(tab.selected.is_empty());
        assert!(tab.pending_select.is_none());
        assert!(!tab.scroll_to_selected);
        assert!(tab.error.is_none());
    }

    #[test]
    fn address_existing_file_from_another_folder_selects_after_directory_loaded() {
        let root = temp_test_dir("address_case_b");
        let parent = root.join("parent");
        let other = root.join("other");
        std::fs::create_dir_all(&parent).expect("crear padre");
        std::fs::create_dir_all(&other).expect("crear otra carpeta");
        let target = parent.join("destino.txt");
        std::fs::write(&target, b"hola").expect("crear archivo");
        let tab = Tab::new(1, other);

        let mut app = test_app(tab);
        app.prepare_existing_file_address(0, &target, &parent);
        {
            let tab = &app.tabs[0];
            assert!(matches!(&tab.location, TabLocation::Path(path) if path == &parent));
            assert!(tab.loading);
            assert_eq!(tab.pending_select.as_deref(), Some(target.as_path()));
        }

        let request_id = app.tabs[0].pending_request.expect("petición pendiente");
        app.fs_tx
            .send(FsMessage::DirectoryLoaded {
                tab_id: app.tabs[0].id,
                request_id,
                result: Ok(vec![entry_at(&target)]),
            })
            .expect("simular DirectoryLoaded");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_fs_messages();
            if !app.tabs[0].loading {
                break;
            }
            assert!(Instant::now() < deadline, "carga de carpeta agotada");
            std::thread::sleep(Duration::from_millis(10));
        }

        let tab = &app.tabs[0];
        assert!(tab.error.is_none());
        assert!(tab.selected.contains(&target));
        assert!(tab.scroll_to_selected);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn address_error_case_c_closes_with_escape_and_preserves_view() {
        let parent = PathBuf::from(r"C:\root");
        let requested = parent.join("no_existe.txt");
        let mut tab = Tab::new(1, parent.clone());
        tab.set_entries(vec![entry_at(&parent.join("a.txt")), entry_at(&parent.join("b.txt"))]);
        let mut app = test_app(tab);

        app.apply_address_resolution(
            0,
            AddressResolution::MissingWithExistingParent {
                requested: requested.clone(),
                parent: parent.clone(),
            },
        );
        assert!(matches!(
            &app.dialog,
            Some(Dialog::AddressError { requested: r, opened_parent: Some(p) })
                if r == &requested && p == &parent
        ));
        let entries_before = app.tabs[0].entries.len();
        let location_before = app.tabs[0].location.clone();

        run_dialog_frame(&mut app, Vec::new());
        assert!(app.dialog.is_some());
        run_dialog_frame(
            &mut app,
            vec![key_event(Key::Escape, true), key_event(Key::Escape, false)],
        );

        assert!(app.dialog.is_none());
        assert_eq!(app.tabs[0].entries.len(), entries_before);
        assert_eq!(app.tabs[0].location, location_before);
        assert!(app.tabs[0].error.is_none());
    }

    #[test]
    fn address_error_case_d_closes_with_enter_and_preserves_view() {
        let parent = PathBuf::from(r"C:\root");
        let requested = PathBuf::from(r"C:\no_existe\archivo.txt");
        let mut tab = Tab::new(1, parent);
        tab.set_entries(vec![entry_at(Path::new(r"C:\root\a.txt"))]);
        let mut app = test_app(tab);

        app.apply_address_resolution(
            0,
            AddressResolution::MissingWithMissingParent {
                requested: requested.clone(),
            },
        );
        assert!(matches!(
            &app.dialog,
            Some(Dialog::AddressError { requested: r, opened_parent: None })
                if r == &requested
        ));
        let entries_before = app.tabs[0].entries.len();
        let location_before = app.tabs[0].location.clone();

        run_dialog_frame(&mut app, Vec::new());
        assert!(app.dialog.is_some());
        run_dialog_frame(
            &mut app,
            vec![key_event(Key::Enter, true), key_event(Key::Enter, false)],
        );

        assert!(app.dialog.is_none());
        assert_eq!(app.tabs[0].entries.len(), entries_before);
        assert_eq!(app.tabs[0].location, location_before);
        assert!(app.tabs[0].error.is_none());
    }

    #[test]
    fn undo_redo_shortcuts_blocked_when_text_or_modal_focused() {
        assert!(file_undo_redo_allowed(
            false, false, false, false, false, false
        ));

        let blocked_states = [
            (true, false, false, false, false, false),
            (false, true, false, false, false, false),
            (false, false, true, false, false, false),
            (false, false, false, true, false, false),
            (false, false, false, false, true, false),
            (false, false, false, false, false, true),
        ];
        for (
            text_focus,
            popup_open,
            path_edit_mode,
            focus_path_input,
            filter_focus_input,
            overlay_open,
        ) in blocked_states
        {
            assert!(
                !file_undo_redo_allowed(
                    text_focus,
                    popup_open,
                    path_edit_mode,
                    focus_path_input,
                    filter_focus_input,
                    overlay_open,
                ),
                "should block undo/redo for ({text_focus}, {popup_open}, {path_edit_mode}, {focus_path_input}, {filter_focus_input}, {overlay_open})"
            );
        }

        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.set_entries(vec![entry_at(Path::new(r"C:\root\a.txt"))]);
        let mut app = test_app(tab);
        app.undo_history.record(UndoAction::CreateBatch {
            entries: vec![CreateEntry {
                path: PathBuf::from(r"C:\root\a.txt"),
                is_dir: false,
            }],
        });
        let ctx = app.ctx.clone();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0));

        // Con un modal abierto, Ctrl+Z no se consume ni modifica el historial.
        app.dialog = Some(Dialog::ConfirmDefaultExplorer);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![key_event_with_modifiers(Key::Z, true, Modifiers::CTRL)],
                ..Default::default()
            },
            |_ui| app.handle_shortcuts(),
        );
        output.textures_delta.clear();
        assert_eq!(app.undo_history.undo_len(), 1);
        assert!(!app.undo_in_progress);
        assert!(ctx.input(|input| {
            input.events.iter().any(|event| matches!(
                event,
                egui::Event::Key {
                    key: Key::Z,
                    pressed: true,
                    ..
                }
            ))
        }));

        // Con un campo de texto enfocado, Ctrl+Z queda para el TextEdit de egui.
        app.dialog = None;
        let mut text = "hola".to_owned();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut text));
                response.request_focus();
            },
        );
        output.textures_delta.clear();
        assert!(ctx.text_edit_focused());

        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![key_event_with_modifiers(Key::Z, true, Modifiers::CTRL)],
                ..Default::default()
            },
            |_ui| app.handle_shortcuts(),
        );
        output.textures_delta.clear();
        assert_eq!(app.undo_history.undo_len(), 1);
        assert!(!app.undo_in_progress);
        assert!(ctx.input(|input| {
            input.events.iter().any(|event| matches!(
                event,
                egui::Event::Key {
                    key: Key::Z,
                    pressed: true,
                    ..
                }
            ))
        }));
    }

    #[test]
    fn palette_includes_undo_and_redo_only_when_available_with_action_subtitles() {
        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.set_entries(vec![entry_at(Path::new(r"C:\root\a.txt"))]);
        let mut app = test_app(tab);
        app.lang = Lang::Es;

        app.open_palette();
        {
            let entries = &app.palette.as_ref().expect("paleta").entries;
            assert!(!entries.iter().any(|entry| entry.action == PaletteAction::Undo));
            assert!(!entries.iter().any(|entry| entry.action == PaletteAction::Redo));
        }

        app.undo_history.record(UndoAction::RenameBatch {
            pairs: vec![
                (
                    PathBuf::from(r"C:\root\a.txt"),
                    PathBuf::from(r"C:\root\b.txt"),
                ),
                (
                    PathBuf::from(r"C:\root\c.txt"),
                    PathBuf::from(r"C:\root\d.txt"),
                ),
            ],
        });
        app.open_palette();
        {
            let entries = &app.palette.as_ref().expect("paleta").entries;
            let undo = entries
                .iter()
                .find(|entry| entry.action == PaletteAction::Undo)
                .expect("entrada Deshacer");
            assert_eq!(undo.title, "Deshacer");
            assert_eq!(undo.subtitle, "Renombrar 2 elementos");
            assert_eq!(undo.shortcut, "Ctrl+Z");
            assert_eq!(undo.category, PaletteCategory::Action);
            assert!(!entries.iter().any(|entry| entry.action == PaletteAction::Redo));
        }

        app.undo_history.push_redo(UndoAction::CopyBatch {
            entries: vec![(
                Some(PathBuf::from(r"C:\root\origen.txt")),
                PathBuf::from(r"C:\root\copia.txt"),
            )],
        });
        app.open_palette();
        {
            let entries = &app.palette.as_ref().expect("paleta").entries;
            let redo = entries
                .iter()
                .find(|entry| entry.action == PaletteAction::Redo)
                .expect("entrada Rehacer");
            assert_eq!(redo.title, "Rehacer");
            assert_eq!(redo.subtitle, "Copiar 1 elemento");
            assert_eq!(redo.shortcut, "Ctrl+Y");
            assert_eq!(redo.category, PaletteCategory::Action);
        }

        let mut non_redoable = UndoHistory::new();
        non_redoable.push_redo(UndoAction::CopyBatch {
            entries: vec![(None, PathBuf::from(r"C:\root\virtual.txt"))],
        });
        app.undo_history = non_redoable;
        app.open_palette();
        let entries = &app.palette.as_ref().expect("paleta").entries;
        assert!(!entries.iter().any(|entry| entry.action == PaletteAction::Redo));
    }
}
