//! Operaciones de sistema de archivos que nunca deben bloquear el hilo de la UI.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use walkdir::WalkDir;

use crate::app::StartupSpan;
use crate::network::{self, SmbAuthRequest};
use crate::taskbar::TransferTelemetry;
use crate::undo::{CreateEntry, UndoAction, unix_now};
use crate::util::{same_path, same_volume, strip_extended_prefix, to_fs_path};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
#[cfg(windows)]
use windows_sys::Win32::System::Power::GetDevicePowerState;

pub(crate) const DRIVE_UNKNOWN: u32 = 0;
pub(crate) const DRIVE_NO_ROOT_DIR: u32 = 1;
#[allow(dead_code)]
pub(crate) const DRIVE_REMOVABLE: u32 = 2;
pub(crate) const DRIVE_FIXED: u32 = 3;
pub(crate) const DRIVE_REMOTE: u32 = 4;
pub(crate) const DRIVE_CDROM: u32 = 5;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const COPY_BUFFER_SIZE: usize = 512 * 1024;
const CONFLICT_POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_ERRORS: usize = 25;

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
#[cfg(windows)]
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Indica si los metadatos corresponden a un enlace simbólico o punto de unión.
#[cfg(windows)]
pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.file_type().is_symlink()
}

#[cfg(not(windows))]
pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Indica si los metadatos corresponden a un punto de reanálisis de carpeta.
#[cfg(windows)]
pub(crate) fn is_dir_reparse_point(metadata: &fs::Metadata) -> bool {
    is_reparse_point(metadata)
        && (metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 || metadata.is_dir())
}

#[cfg(not(windows))]
pub(crate) fn is_dir_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink() && metadata.is_dir()
}

#[derive(Clone, Copy, Debug, Default)]
pub struct VisibilityOptions {
    pub show_hidden: bool,
    pub show_system: bool,
}

/// Etiqueta de volumen y ruta de montaje de una unidad.
#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub path: PathBuf,
    pub label: String,
    pub total_space: u64,
    pub available_space: u64,
    pub remote: bool,
    pub sleeping: bool,
}

impl DriveInfo {
    pub fn display_name(&self) -> String {
        let mount = self.path.display().to_string();
        let mount = mount.trim_end_matches(['\\', '/']);
        if self.label.is_empty() {
            mount.to_owned()
        } else {
            format!("{} ({mount})", self.label)
        }
    }

    pub fn used_space(&self) -> u64 {
        self.total_space.saturating_sub(self.available_space)
    }

    pub fn used_fraction(&self) -> Option<f32> {
        (self.total_space > 0).then(|| self.used_space() as f32 / self.total_space as f32)
    }
}

/// Espacio total y disponible de una unidad.
#[derive(Clone, Copy, Debug)]
pub struct DiskUsage {
    pub total: u64,
    pub available: u64,
}

impl DiskUsage {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            self.used() as f32 / self.total as f32
        }
    }
}

/// Metadatos mínimos que necesita la tabla. Se calculan en el hilo de trabajo.
#[derive(Clone, Debug)]
pub struct EntryInfo {
    pub name: String,
    /// El nombre ya normalizado evita asignaciones y conversiones al filtrar/ordenar.
    pub name_lower: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    /// Carpeta contenedora relativa a la raíz de búsqueda. Sólo se usa al
    /// mostrar resultados recursivos.
    pub relative_location: Option<String>,
    pub is_mpeg_ts: bool,
}

/// Datos completos para el diálogo de propiedades. En carpetas, `size` es el
/// total calculado recursivamente en segundo plano.
#[derive(Clone, Debug)]
pub struct PropertiesData {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub readonly: bool,
    pub hidden: bool,
    pub system: bool,
    pub files: usize,
    pub folders: usize,
    pub disk: Option<DiskUsage>,
}

/// Clasificación del tipo combinado en una selección múltiple.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MultiKind {
    FoldersOnly,
    CommonExtension(String),
    FilesWithoutExtension,
    Mixed,
}

/// Propiedades agregadas para una selección de 2 o más elementos.
#[derive(Clone, Debug)]
pub struct MultiPropertiesData {
    pub selected_files: usize,
    pub selected_folders: usize,
    pub total_files: usize,
    pub total_folders: usize,
    pub kind: MultiKind,
    pub common_location: Option<PathBuf>,
    pub total_size: u64,
    pub size_on_disk: u64,
    pub finished: bool,
}

/// Error al leer un directorio. Incluye la petición de credenciales SMB cuando
/// Windows devuelve un código de acceso o inicio de sesión.
#[derive(Clone, Debug)]
pub struct DirectoryError {
    pub message: String,
    pub auth: Option<SmbAuthRequest>,
}

/// Resultado de resolver una ruta escrita en la barra de direcciones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressResolution {
    Directory(PathBuf),
    VirtualZip(PathBuf),
    ExistingFile {
        path: PathBuf,
        parent: PathBuf,
        file_name: String,
    },
    MissingWithExistingParent {
        requested: PathBuf,
        parent: PathBuf,
    },
    MissingWithMissingParent {
        requested: PathBuf,
    },
}

/// Eventos que llegan al hilo principal desde los trabajadores.
#[derive(Debug)]
pub enum FsMessage {
    SystemThemeRead { dark: bool },
    TabDetached { tab_id: u64 },
    ClipboardRead {
        target_dir: PathBuf,
        native: Option<(Vec<PathBuf>, bool)>,
    },
    VirtualFilesPasted {
        target_dir: PathBuf,
        result: Result<Vec<PathBuf>, String>,
    },
    DirectoryLoaded {
        tab_id: u64,
        request_id: u64,
        result: Result<Vec<EntryInfo>, DirectoryError>,
    },
    AddressResolved {
        tab_id: u64,
        request_id: u64,
        resolution: AddressResolution,
    },
    DrivesLoaded {
        generation: u64,
        drives: Vec<DriveInfo>,
    },
    DriveUpdated {
        generation: u64,
        drive: DriveInfo,
    },
    WindowsPinsImported {
        result: Result<Vec<PathBuf>, String>,
        silent: bool,
    },
    PropertiesLoaded {
        request_id: u64,
        result: Result<PropertiesData, String>,
    },
    PropertiesSha256 {
        request_id: u64,
        result: Result<String, String>,
    },
    RecentLoaded(crate::recent::RecentHistory),
    ConfigReloaded(crate::config::Config),
    DefaultExplorerState(bool),
    DefaultExplorerUpdated(Result<bool, String>),
    MultiPropertiesUpdated {
        request_id: u64,
        data: MultiPropertiesData,
    },
    SessionTabsLoaded {
        paths: Vec<PathBuf>,
    },
    OpenFinished {
        error: Option<String>,
    },
    SmbConnectFinished {
        tab_id: u64,
        target: PathBuf,
        result: Result<(), String>,
    },
    FileCreated {
        request_id: u64,
        path: PathBuf,
        result: Result<(), std::io::Error>,
    },
    OperationProgress {
        op_id: u64,
        done: usize,
        total: usize,
        bytes_done: u64,
        bytes_total: u64,
        bytes_per_sec: f64,
        current_file: PathBuf,
    },
    ConflictRequest {
        op_id: u64,
        info: ConflictInfo,
        response: Sender<ConflictResponse>,
    },
    OperationFinished {
        op_id: u64,
        outcome: OperationOutcome,
    },
    UndoFinished {
        outcome: crate::undo::UndoOutcome,
    },
    BatchRenamed {
        result: Result<Vec<(PathBuf, PathBuf)>, String>,
        refresh_dirs: Vec<PathBuf>,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

/// Resultado de una operación de archivos completa.
#[derive(Debug, Clone)]
pub struct OperationOutcome {
    pub summary: String,
    pub error: Option<String>,
    pub errors: Vec<String>,
    pub refresh_dirs: Vec<PathBuf>,
    pub cancelled: bool,
    pub undo: Option<UndoAction>,
}

impl OperationOutcome {
    fn success(summary: impl Into<String>, refresh_dirs: Vec<PathBuf>) -> Self {
        Self {
            summary: summary.into(),
            error: None,
            errors: Vec::new(),
            refresh_dirs,
            cancelled: false,
            undo: None,
        }
    }

    fn failure(message: impl Into<String>, refresh_dirs: Vec<PathBuf>) -> Self {
        Self {
            summary: String::new(),
            error: Some(message.into()),
            errors: Vec::new(),
            refresh_dirs,
            cancelled: false,
            undo: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferMode {
    Copy,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChoice {
    Replace,
    Skip,
    KeepBoth,
    Cancel,
}

#[derive(Clone, Debug)]
pub struct ConflictInfo {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub source_size: u64,
    pub destination_size: u64,
    pub source_modified: Option<SystemTime>,
    pub destination_modified: Option<SystemTime>,
}

#[derive(Debug)]
pub struct ConflictResponse {
    pub choice: ConflictChoice,
    pub apply_to_all: bool,
}

/// Datos de una copia o movimiento que se ejecuta en segundo plano.
pub struct TransferRequest {
    pub op_id: u64,
    pub sources: Vec<PathBuf>,
    pub target_dir: PathBuf,
    pub mode: TransferMode,
    pub cancel: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
    pub telemetry: Arc<TransferTelemetry>,
    pub ui_suspended: Arc<AtomicBool>,
    pub in_flight: Arc<AtomicUsize>,
    pub batch_failures: Arc<AtomicUsize>,
}

/// Lee un directorio desde un hilo de trabajo. Se usa también en modo CLI.
pub fn read_directory_blocking(
    path: &Path,
    visibility: VisibilityOptions,
) -> Result<Vec<EntryInfo>, DirectoryError> {
    read_directory(path, visibility)
}

/// Filtra las pestañas de la última sesión sin bloquear la interfaz.
pub fn spawn_filter_session_tabs(ctx: egui::Context, tx: Sender<FsMessage>, paths: Vec<PathBuf>) {
    thread::spawn(move || {
        let mut seen = HashSet::new();
        let paths = paths
            .into_iter()
            .filter(|path| {
                if is_path_on_sleeping_or_remote_drive(path) {
                    true
                } else {
                    path.is_dir()
                }
            })
            .filter(|path| seen.insert(path.to_string_lossy().to_lowercase()))
            .collect();
        let _ = tx.send(FsMessage::SessionTabsLoaded { paths });
        ctx.request_repaint();
    });
}

/// Resuelve una ruta de la barra de direcciones sin bloquear el hilo de la UI.
pub fn spawn_resolve_address(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    tab_id: u64,
    request_id: u64,
    path: PathBuf,
) {
    thread::spawn(move || {
        let resolution = resolve_address_target(path);
        let _ = tx.send(FsMessage::AddressResolved {
            tab_id,
            request_id,
            resolution,
        });
        ctx.request_repaint();
    });
}

fn address_error_needs_directory_flow(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    err.raw_os_error().is_some_and(|status| {
        let status = status as u32;
        network::is_auth_status(status) || matches!(status, 1219 | 2202)
    })
}

/// Clasifica una ruta escrita en la barra de direcciones. Se ejecuta en el
/// hilo worker para no hacer E/S en el hilo de la UI.
pub fn resolve_address_target(path: PathBuf) -> AddressResolution {
    let fs_path = to_fs_path(&path);
    match fs::metadata(&fs_path) {
        Ok(meta) if meta.is_dir() => AddressResolution::Directory(path),
        Ok(_) => {
            if crate::archive::is_zip_path(&path) {
                return AddressResolution::VirtualZip(path);
            }
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf);
            let file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            match parent {
                Some(parent) => AddressResolution::ExistingFile {
                    path,
                    parent,
                    file_name,
                },
                None => AddressResolution::Directory(path),
            }
        }
        Err(err) => {
            if address_error_needs_directory_flow(&err) {
                return AddressResolution::Directory(path);
            }
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf);
            if let Some(parent) = parent
                && fs::metadata(to_fs_path(&parent)).is_ok_and(|meta| meta.is_dir())
            {
                AddressResolution::MissingWithExistingParent {
                    requested: path,
                    parent,
                }
            } else {
                AddressResolution::MissingWithMissingParent { requested: path }
            }
        }
    }
}

/// Lee un directorio en un hilo aparte y devuelve los metadatos ya recopilados.
pub fn spawn_load_dir(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    tab_id: u64,
    request_id: u64,
    path: PathBuf,
    visibility: VisibilityOptions,
) {
    thread::spawn(move || {
        let span = StartupSpan::start_with("spawn_load_dir", || path.display().to_string());
        let result = read_directory(&path, visibility);
        drop(span);
        let _ = tx.send(FsMessage::DirectoryLoaded {
            tab_id,
            request_id,
            result,
        });
        ctx.request_repaint();
    });
}

/// Datos de una conexión SMB que se ejecuta en segundo plano.
pub struct SmbConnectRequest {
    pub tab_id: u64,
    pub target: PathBuf,
    pub remote: String,
    pub user: String,
    pub password: String,
    pub remember: bool,
}

impl Drop for SmbConnectRequest {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.user.zeroize();
        self.password.zeroize();
    }
}

/// Crea una sesión SMB en segundo plano y avisa al hilo principal al terminar.
pub fn spawn_smb_connect(ctx: egui::Context, tx: Sender<FsMessage>, request: SmbConnectRequest) {
    thread::spawn(move || {
        let result = network::connect_share(
            &request.remote,
            &request.user,
            &request.password,
            request.remember,
        )
        .map_err(|failure| failure.message);
        let _ = tx.send(FsMessage::SmbConnectFinished {
            tab_id: request.tab_id,
            target: request.target.clone(),
            result,
        });
        ctx.request_repaint();
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrivePowerState {
    On,
    Sleeping,
    Unknown,
}

#[cfg(windows)]
struct OwnedHandle(HANDLE);

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` es un handle válido y propiedad exclusiva de esta guarda.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Consulta el estado de energía de una unidad abriendo su dispositivo con
/// acceso 0 (sin emitir E/S ni despertar HDDs dormidos).
#[cfg(windows)]
pub(crate) fn query_drive_power_state(letter: char) -> DrivePowerState {
    let letter = letter.to_ascii_uppercase();
    let wide: Vec<u16> = format!(r"\\.\{letter}:")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` es UTF-16 terminado en nulo; el acceso 0 no genera E/S,
    // los punteros opcionales son nulos y el handle resultante se envuelve en `OwnedHandle`.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return DrivePowerState::Unknown;
    }
    let handle = OwnedHandle(raw);
    let mut is_on: windows_sys::core::BOOL = 0;
    // SAFETY: `handle.0` es un handle de dispositivo válido y `is_on` es escribible en pila.
    let ok = unsafe { GetDevicePowerState(handle.0, &mut is_on) };
    if ok != 0 {
        if is_on != 0 {
            DrivePowerState::On
        } else {
            DrivePowerState::Sleeping
        }
    } else {
        DrivePowerState::Unknown
    }
}

#[cfg(not(windows))]
pub(crate) fn query_drive_power_state(_letter: char) -> DrivePowerState {
    DrivePowerState::Unknown
}

pub(crate) fn drive_type_for_letter(letter: char) -> u32 {
    let root = PathBuf::from(format!(r"{}:\", letter.to_ascii_uppercase()));
    drive_type_from_api(&root)
}

pub(crate) fn is_path_on_sleeping_or_remote_drive(path: &Path) -> bool {
    if network::is_unc_path(path) {
        return true;
    }
    let Some(letter) = network::drive_letter(path) else {
        return false;
    };
    let drive_type = drive_type_for_letter(letter);
    drive_type == DRIVE_REMOTE
        || (drive_type == DRIVE_FIXED && query_drive_power_state(letter) == DrivePowerState::Sleeping)
}

/// Metadatos de unidad persistidos en `%APPDATA%\yex\drives_cache.json` para
/// mostrar la barra lateral sin despertar discos dormidos.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CachedDriveMeta {
    pub label: String,
    pub total_space: u64,
    pub available_space: u64,
}

fn drives_cache_path() -> PathBuf {
    let base = env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("USERPROFILE")
                .map(|home| PathBuf::from(home).join("AppData").join("Roaming"))
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("yex").join("drives_cache.json")
}

fn load_drives_cache() -> HashMap<char, CachedDriveMeta> {
    #[cfg(feature = "hidden-qa")]
    if crate::hidden_qa::config_path().is_some() {
        return HashMap::new();
    }
    let Ok(bytes) = fs::read(drives_cache_path()) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, CachedDriveMeta>>(&bytes) else {
        return HashMap::new();
    };
    raw.into_iter()
        .filter_map(|(key, meta)| {
            let mut chars = key.trim().chars();
            let letter = chars.next()?.to_ascii_uppercase();
            (chars.next().is_none() && letter.is_ascii_uppercase()).then_some((letter, meta))
        })
        .collect()
}

fn write_drives_cache_atomic(entries: &HashMap<String, CachedDriveMeta>) -> Result<(), String> {
    static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let json = serde_json::to_string(entries)
        .map_err(|err| format!("no se pudo serializar la caché de unidades: {err}"))?;
    let path = drives_cache_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("no se pudo crear «{}»: {err}", parent.display()))?;
    }
    let temp = path.with_file_name("drives_cache.json.tmp");
    {
        let mut file = fs::File::create(&temp)
            .map_err(|err| format!("no se pudo crear «{}»: {err}", temp.display()))?;
        file.write_all(json.as_bytes())
            .map_err(|err| format!("no se pudo escribir «{}»: {err}", temp.display()))?;
        file.sync_all()
            .map_err(|err| format!("no se pudo sincronizar «{}»: {err}", temp.display()))?;
    }
    if let Err(err) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "no se pudo reemplazar «{}»: {err}",
            path.display()
        ));
    }
    Ok(())
}

/// Guarda la caché de unidades de forma atómica en un hilo background.
pub fn spawn_save_drives_cache(entries: HashMap<char, CachedDriveMeta>) {
    #[cfg(feature = "hidden-qa")]
    if crate::hidden_qa::config_path().is_some() {
        return;
    }
    if entries.is_empty() {
        return;
    }
    let serialized: HashMap<String, CachedDriveMeta> = entries
        .into_iter()
        .map(|(letter, meta)| (letter.to_ascii_uppercase().to_string(), meta))
        .collect();
    let _ = thread::Builder::new()
        .name("yex-drives-cache".to_owned())
        .spawn(move || {
            if let Err(err) = write_drives_cache_atomic(&serialized) {
                eprintln!("yex: no se pudo guardar la caché de unidades: {err}");
            }
        });
}

/// Proveedor inyectable de sondeos de unidades para pruebas deterministas.
pub(crate) trait DriveProbeProvider: Send + Sync + 'static {
    fn logical_drive_mask(&self) -> u32;
    fn drive_type(&self, letter: char) -> u32;
    fn power_state(&self, letter: char) -> DrivePowerState;
    fn volume_label(&self, path: &Path) -> Option<String>;
    fn disk_space(&self, path: &Path) -> Option<(u64, u64)>;
}

pub(crate) struct Win32DriveProbeProvider;

impl DriveProbeProvider for Win32DriveProbeProvider {
    fn logical_drive_mask(&self) -> u32 {
        logical_drive_mask_from_api()
    }

    fn drive_type(&self, letter: char) -> u32 {
        drive_type_for_letter(letter)
    }

    fn power_state(&self, letter: char) -> DrivePowerState {
        query_drive_power_state(letter)
    }

    fn volume_label(&self, path: &Path) -> Option<String> {
        volume_label_from_api(path)
    }

    fn disk_space(&self, path: &Path) -> Option<(u64, u64)> {
        disk_space_from_api(path)
    }
}

#[cfg(windows)]
fn logical_drive_mask_from_api() -> u32 {
    // SAFETY: `GetLogicalDrives` no requiere parámetros ni punteros y devuelve una máscara de bits.
    unsafe { GetLogicalDrives() }
}

#[cfg(not(windows))]
fn logical_drive_mask_from_api() -> u32 {
    0
}

fn run_load_drives_with_provider<F>(
    provider: Arc<dyn DriveProbeProvider>,
    generation: u64,
    force_wake: bool,
    cached: HashMap<char, CachedDriveMeta>,
    emit: Arc<F>,
) where
    F: Fn(FsMessage) + Send + Sync + 'static,
{
    let _span = StartupSpan::start("load_drives", "fs_ops::drives");
    let mask = provider.logical_drive_mask();
    let mut discovered: Vec<(char, u32, PathBuf)> = Vec::new();
    for offset in 0..26u8 {
        if mask & (1u32 << offset) == 0 {
            continue;
        }
        let letter = char::from(b'A' + offset);
        let drive_type = provider.drive_type(letter);
        if matches!(drive_type, DRIVE_UNKNOWN | DRIVE_NO_ROOT_DIR) {
            continue;
        }
        discovered.push((letter, drive_type, PathBuf::from(format!("{letter}:\\"))));
    }

    let drives: Vec<DriveInfo> = discovered
        .iter()
        .map(|(letter, drive_type, path)| {
            let remote = *drive_type == DRIVE_REMOTE;
            let cached_meta = cached.get(letter);
            DriveInfo {
                path: path.clone(),
                label: cached_meta.map(|meta| meta.label.clone()).unwrap_or_default(),
                total_space: cached_meta.map_or(0, |meta| meta.total_space),
                available_space: cached_meta.map_or(0, |meta| meta.available_space),
                remote,
                sleeping: false,
            }
        })
        .collect();

    emit(FsMessage::DrivesLoaded { generation, drives });

    for (letter, drive_type, path) in discovered {
        if drive_type == DRIVE_REMOTE && !force_wake {
            continue;
        }
        let provider = Arc::clone(&provider);
        let emit = Arc::clone(&emit);
        let cached_meta = cached.get(&letter).cloned();
        let _ = thread::Builder::new()
            .name(format!("yex-drive-{letter}"))
            .spawn(move || {
                let remote = drive_type == DRIVE_REMOTE;
                let cached_label = cached_meta
                    .as_ref()
                    .map(|meta| meta.label.clone())
                    .unwrap_or_default();
                let cached_total = cached_meta.as_ref().map_or(0, |meta| meta.total_space);
                let cached_available =
                    cached_meta.as_ref().map_or(0, |meta| meta.available_space);

                if !force_wake
                    && drive_type == DRIVE_FIXED
                    && provider.power_state(letter) == DrivePowerState::Sleeping
                {
                    emit(FsMessage::DriveUpdated {
                        generation,
                        drive: DriveInfo {
                            path,
                            label: cached_label,
                            total_space: cached_total,
                            available_space: cached_available,
                            remote,
                            sleeping: true,
                        },
                    });
                    return;
                }

                let label_span = StartupSpan::start_with(
                    "drive_volume_label",
                    || format!("{letter}:\\"),
                );
                let label_result = provider.volume_label(&path);
                drop(label_span);

                let space_span =
                    StartupSpan::start_with("drive_disk_space", || {
                        format!("{letter}:\\")
                    });
                let space_result = provider.disk_space(&path);
                drop(space_span);

                let label = label_result.unwrap_or_else(|| {
                    if remote {
                        String::new()
                    } else {
                        cached_label
                    }
                });
                let fallback_space = if remote {
                    (0, 0)
                } else {
                    (cached_total, cached_available)
                };
                let (total_space, available_space) =
                    space_result.unwrap_or(fallback_space);

                emit(FsMessage::DriveUpdated {
                    generation,
                    drive: DriveInfo {
                        path,
                        label,
                        total_space,
                        available_space,
                        remote,
                        sleeping: false,
                    },
                });
            });
    }
}

/// Enumeración progresiva en dos fases: publica la lista de letras al instante
/// y consulta los metadatos de cada unidad en su propio hilo.
#[cfg(test)]
pub(crate) fn spawn_load_drives_with_provider<F>(
    provider: Arc<dyn DriveProbeProvider>,
    generation: u64,
    force_wake: bool,
    cached: HashMap<char, CachedDriveMeta>,
    emit: F,
) where
    F: Fn(FsMessage) + Send + Sync + 'static,
{
    let emit = Arc::new(emit);
    let _ = thread::Builder::new()
        .name("yex-drives-enum".to_owned())
        .spawn(move || {
            run_load_drives_with_provider(provider, generation, force_wake, cached, emit);
        });
}

/// Enumera las unidades y publica primero la lista rápida; los metadatos se
/// sondean en hilos dedicados por unidad.
pub fn spawn_load_drives(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    generation: u64,
    force_wake: bool,
) {
    #[cfg(feature = "hidden-qa")]
    if let Some(drives) = crate::hidden_qa::demo_drives() {
        let _ = tx.send(FsMessage::DrivesLoaded { generation, drives });
        ctx.request_repaint();
        return;
    }
    let _ = thread::Builder::new()
        .name("yex-drives-enum".to_owned())
        .spawn(move || {
            let cached = {
                let _span = StartupSpan::start("load_drives_cache", "fs_ops::drives");
                load_drives_cache()
            };
            let emit_ctx = ctx.clone();
            let emit = Arc::new(move |message: FsMessage| {
                let _ = tx.send(message);
                emit_ctx.request_repaint();
            });
            run_load_drives_with_provider(
                Arc::new(Win32DriveProbeProvider),
                generation,
                force_wake,
                cached,
                emit,
            );
        });
}

/// Refresca los metadatos de una única unidad cuando el usuario entra en ella.
pub fn spawn_refresh_single_drive(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    generation: u64,
    letter: char,
) {
    let letter = letter.to_ascii_uppercase();
    let _ = thread::Builder::new()
        .name(format!("yex-drive-refresh-{letter}"))
        .spawn(move || {
            let provider = Win32DriveProbeProvider;
            let root = PathBuf::from(format!("{letter}:\\"));
            let label_span =
                StartupSpan::start_with("drive_volume_label", || format!("{letter}:\\"));
            let label_result = provider.volume_label(&root);
            drop(label_span);
            let space_span =
                StartupSpan::start_with("drive_disk_space", || format!("{letter}:\\"));
            let space_result = provider.disk_space(&root);
            drop(space_span);
            let drive_type = provider.drive_type(letter);
            let remote = drive_type == DRIVE_REMOTE;
            let label = label_result.unwrap_or_default();
            let (total_space, available_space) = space_result.unwrap_or((0, 0));
            let drive = DriveInfo {
                path: root,
                label: label.clone(),
                total_space,
                available_space,
                remote,
                sleeping: false,
            };
            let _ = tx.send(FsMessage::DriveUpdated { generation, drive });
            ctx.request_repaint();
            if !label.is_empty() || total_space > 0 {
                let mut cached = load_drives_cache();
                cached.insert(
                    letter,
                    CachedDriveMeta {
                        label,
                        total_space,
                        available_space,
                    },
                );
                spawn_save_drives_cache(cached);
            }
        });
}

#[cfg(windows)]
fn drive_type_from_api(path: &Path) -> u32 {
    let mut root: Vec<u16> = path.as_os_str().encode_wide().collect();
    if root.last() != Some(&u16::from(b'\\')) {
        root.push(u16::from(b'\\'));
    }
    root.push(0);

    // SAFETY: `root` es una cadena UTF-16 terminada en nulo válida durante toda la llamada.
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

#[cfg(not(windows))]
fn drive_type_from_api(_path: &Path) -> u32 {
    DRIVE_UNKNOWN
}

/// Consulta el Acceso rápido de Windows mediante Shell COM en un hilo worker
/// (sin bloquear la UI ni lanzar procesos externos).
pub fn spawn_import_windows_pins(ctx: egui::Context, tx: Sender<FsMessage>, silent: bool) {
    thread::Builder::new()
        .name("yex-pins-import".to_owned())
        .spawn(move || {
            let result = crate::shell::query_windows_quick_access_pins();
            let _ = tx.send(FsMessage::WindowsPinsImported { result, silent });
            ctx.request_repaint();
        })
        .ok();
}

/// Indica si una ruta es la raíz de una unidad o de un recurso de red.
fn is_volume_root(path: &Path) -> bool {
    path.has_root() && path.parent().is_none()
}

fn disk_usage_for(path: &Path) -> Option<DiskUsage> {
    let root = volume_root_path(path)?;
    let (total, available) = disk_space_from_api(&root)?;
    Some(DiskUsage { total, available })
}

fn volume_root_path(path: &Path) -> Option<PathBuf> {
    let mut root = path.components().next()?.as_os_str().to_string_lossy().into_owned();
    if root.is_empty() {
        return None;
    }
    if !root.ends_with(['\\', '/']) {
        root.push('\\');
    }
    Some(PathBuf::from(root))
}

/// Calcula las propiedades de un archivo o carpeta en segundo plano. En
/// carpetas recorre el árbol para obtener el tamaño total y los recuentos.
pub fn spawn_load_properties(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    request_id: u64,
    path: PathBuf,
    cancel: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let Some(result) = load_properties(&path, &cancel) else {
            return;
        };
        let _ = tx.send(FsMessage::PropertiesLoaded { request_id, result });
        ctx.request_repaint();
    });
}

/// Calcula propiedades agregadas de varios elementos de forma progresiva y
/// cancelable en segundo plano.
pub fn spawn_load_multi_properties(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    request_id: u64,
    paths: Vec<PathBuf>,
    cancel: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        load_multi_properties_streaming(&paths, &cancel, |snapshot| {
            let _ = tx.send(FsMessage::MultiPropertiesUpdated {
                request_id,
                data: snapshot,
            });
            ctx.request_repaint();
        });
    });
}

/// Calcula la carpeta padre común de una lista de rutas, o `None` si provienen
/// de ubicaciones distintas.
pub fn common_parent_dir(paths: &[PathBuf]) -> Option<PathBuf> {
    let first = paths.first()?.parent()?;
    if first.as_os_str().is_empty() {
        return None;
    }
    if paths
        .iter()
        .all(|path| path.parent().is_some_and(|parent| same_path(parent, first)))
    {
        Some(first.to_path_buf())
    } else {
        None
    }
}

/// Determina si una selección múltiple comparte un único tipo o mezcla varios.
pub fn classify_multi_kind(items: &[(PathBuf, bool)]) -> MultiKind {
    if items.is_empty() {
        return MultiKind::Mixed;
    }
    let all_dirs = items.iter().all(|(_, is_dir)| *is_dir);
    if all_dirs {
        return MultiKind::FoldersOnly;
    }
    let any_dir = items.iter().any(|(_, is_dir)| *is_dir);
    if any_dir {
        return MultiKind::Mixed;
    }

    let mut first_ext: Option<Option<String>> = None;
    for (path, _) in items {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .filter(|e| !e.is_empty());
        match &first_ext {
            None => first_ext = Some(ext),
            Some(prev) if prev == &ext => {}
            Some(_) => return MultiKind::Mixed,
        }
    }

    match first_ext.flatten() {
        Some(ext) => MultiKind::CommonExtension(ext),
        None => MultiKind::FilesWithoutExtension,
    }
}

pub fn round_up_to_cluster(bytes: u64, cluster_size: u64) -> u64 {
    if bytes == 0 {
        return 0;
    }
    let cluster = cluster_size.max(1);
    bytes.div_ceil(cluster).saturating_mul(cluster)
}

#[cfg(windows)]
fn volume_cluster_size(path: &Path) -> u64 {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceW;

    let root = path
        .components()
        .next()
        .map(|comp| {
            let mut s = comp.as_os_str().to_string_lossy().into_owned();
            if !s.ends_with('\\') {
                s.push('\\');
            }
            s
        });
    let Some(root) = root else {
        return 4096;
    };
    let wide: Vec<u16> = std::ffi::OsStr::new(&root)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut sectors_per_cluster: u32 = 0;
    let mut bytes_per_sector: u32 = 0;
    let mut free_clusters: u32 = 0;
    let mut total_clusters: u32 = 0;
    // SAFETY: `wide` es UTF-16 terminado en nulo y todos los punteros de salida apuntan a variables locales válidas.
    let ok = unsafe {
        GetDiskFreeSpaceW(
            wide.as_ptr(),
            &mut sectors_per_cluster,
            &mut bytes_per_sector,
            &mut free_clusters,
            &mut total_clusters,
        )
    };
    if ok != 0 && sectors_per_cluster > 0 && bytes_per_sector > 0 {
        u64::from(sectors_per_cluster).saturating_mul(u64::from(bytes_per_sector))
    } else {
        4096
    }
}

#[cfg(not(windows))]
fn volume_cluster_size(_path: &Path) -> u64 {
    4096
}

#[cfg(windows)]
fn file_size_on_disk(path: &Path, logical_size: u64, cluster_size: u64) -> u64 {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW;

    if logical_size == 0 {
        return 0;
    }
    let fs_path = to_fs_path(path);
    let wide: Vec<u16> = fs_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut high: u32 = 0;
    // SAFETY: `wide` es UTF-16 terminado en nulo y `high` es escribible en pila.
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    const INVALID_FILE_SIZE: u32 = u32::MAX;
    // SAFETY: `GetLastError` consulta el código de error del hilo actual sin precondiciones de memoria.
    let allocated = if low != INVALID_FILE_SIZE || unsafe { GetLastError() } == 0 {
        (u64::from(high) << 32) | u64::from(low)
    } else {
        logical_size
    };
    round_up_to_cluster(allocated, cluster_size)
}

#[cfg(not(windows))]
fn file_size_on_disk(_path: &Path, logical_size: u64, cluster_size: u64) -> u64 {
    round_up_to_cluster(logical_size, cluster_size)
}

fn load_multi_properties_streaming(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    mut on_update: impl FnMut(MultiPropertiesData),
) -> Option<MultiPropertiesData> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let common_location = common_parent_dir(paths);
    let cluster_size = paths
        .first()
        .map(|p| volume_cluster_size(p))
        .unwrap_or(4096);

    let mut items: Vec<(PathBuf, bool)> = Vec::with_capacity(paths.len());
    let mut selected_files = 0usize;
    let mut selected_folders = 0usize;
    let mut total_files = 0usize;
    let mut total_folders = 0usize;
    let mut total_size = 0u64;
    let mut size_on_disk = 0u64;
    let mut dirs_to_walk: Vec<PathBuf> = Vec::new();

    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let fs_path = to_fs_path(path);
        let root_is_dir_reparse = fs::symlink_metadata(&fs_path)
            .map(|metadata| is_dir_reparse_point(&metadata))
            .unwrap_or(false);
        match fs::metadata(&fs_path) {
            Ok(meta) if meta.is_dir() => {
                selected_folders = selected_folders.saturating_add(1);
                total_folders = total_folders.saturating_add(1);
                items.push((path.clone(), true));
                if !root_is_dir_reparse {
                    dirs_to_walk.push(path.clone());
                }
            }
            Ok(meta) => {
                selected_files = selected_files.saturating_add(1);
                total_files = total_files.saturating_add(1);
                let len = meta.len();
                total_size = total_size.saturating_add(len);
                size_on_disk =
                    size_on_disk.saturating_add(file_size_on_disk(path, len, cluster_size));
                items.push((path.clone(), false));
            }
            Err(_) => {
                selected_files = selected_files.saturating_add(1);
                items.push((path.clone(), false));
            }
        }
    }

    let kind = classify_multi_kind(&items);
    let mut data = MultiPropertiesData {
        selected_files,
        selected_folders,
        total_files,
        total_folders,
        kind,
        common_location,
        total_size,
        size_on_disk,
        finished: dirs_to_walk.is_empty(),
    };

    on_update(data.clone());
    if data.finished {
        return Some(data);
    }

    let mut last_emit = Instant::now();
    for dir in dirs_to_walk {
        let fs_dir = to_fs_path(&dir);
        for entry in WalkDir::new(fs_dir.as_ref())
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !entry
                        .metadata()
                        .map(|metadata| is_reparse_point(&metadata))
                        .unwrap_or(false)
            })
        {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let Ok(entry) = entry else {
                continue;
            };
            if entry.depth() == 0 {
                continue;
            }
            if entry.file_type().is_dir() {
                data.total_folders = data.total_folders.saturating_add(1);
            } else if entry.file_type().is_file() {
                data.total_files = data.total_files.saturating_add(1);
                if let Ok(meta) = entry.metadata() {
                    let len = meta.len();
                    data.total_size = data.total_size.saturating_add(len);
                    data.size_on_disk = data.size_on_disk.saturating_add(file_size_on_disk(
                        entry.path(),
                        len,
                        cluster_size,
                    ));
                }
            }

            if last_emit.elapsed() >= Duration::from_millis(120) {
                on_update(data.clone());
                last_emit = Instant::now();
            }
        }
    }

    data.finished = true;
    on_update(data.clone());
    Some(data)
}

#[cfg(test)]
pub fn aggregate_multi_properties_blocking(
    paths: &[PathBuf],
    cancel: &AtomicBool,
) -> Option<MultiPropertiesData> {
    load_multi_properties_streaming(paths, cancel, |_| {})
}

/// Calcula las propiedades desde el hilo que llama, sin pasar por la UI.
pub fn load_properties_blocking(path: &Path) -> Result<PropertiesData, String> {
    let cancel = AtomicBool::new(false);
    load_properties(path, &cancel).unwrap_or_else(|| {
        Err(format!(
            "No se pudieron calcular las propiedades de «{}».",
            path.display()
        ))
    })
}

/// Indica si la ruta está en una unidad local o en una unidad de red.
pub fn volume_kind(path: &Path) -> &'static str {
    if network::is_unc_path(path) {
        return "network";
    }
    #[cfg(windows)]
    {
        if network::drive_letter(path).is_some() && drive_type_from_api(path) == DRIVE_REMOTE {
            return "network";
        }
    }
    "local"
}

fn load_properties(path: &Path, cancel: &AtomicBool) -> Option<Result<PropertiesData, String>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let fs_path = to_fs_path(path);
    let root_is_dir_reparse = fs::symlink_metadata(&fs_path)
        .map(|metadata| is_dir_reparse_point(&metadata))
        .unwrap_or(false);
    let metadata = match fs::metadata(&fs_path) {
        Ok(metadata) => metadata,
        Err(err) => {
            return Some(Err(format!(
                "No se pudieron leer las propiedades de «{}»: {err}",
                path.display()
            )));
        }
    };

    let is_dir = metadata.is_dir();
    let attributes = metadata_attributes(&metadata);
    let volume = is_volume_root(path);
    let disk = volume.then(|| disk_usage_for(path)).flatten();
    let mut data = PropertiesData {
        path: path.to_path_buf(),
        is_dir,
        size: if is_dir { 0 } else { metadata.len() },
        created: metadata.created().ok(),
        modified: metadata.modified().ok(),
        accessed: metadata.accessed().ok(),
        readonly: attributes & FILE_ATTRIBUTE_READONLY != 0,
        hidden: attributes & FILE_ATTRIBUTE_HIDDEN != 0,
        system: attributes & FILE_ATTRIBUTE_SYSTEM != 0,
        files: 0,
        folders: 0,
        disk,
    };

    if let Some(disk) = data.disk {
        data.size = disk.used();
    } else if is_dir && !volume && !root_is_dir_reparse {
        for entry in WalkDir::new(fs_path.as_ref())
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !entry
                        .metadata()
                        .map(|metadata| is_reparse_point(&metadata))
                        .unwrap_or(false)
            })
        {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let Ok(entry) = entry else {
                continue;
            };
            if entry.depth() == 0 {
                continue;
            }

            if entry.file_type().is_dir() {
                data.folders = data.folders.saturating_add(1);
            } else if entry.file_type().is_file() {
                data.files = data.files.saturating_add(1);
                if let Ok(metadata) = entry.metadata() {
                    data.size = data.size.saturating_add(metadata.len());
                }
            }
        }
    }

    Some(Ok(data))
}

pub fn spawn_new_window(ctx: egui::Context, tx: Sender<FsMessage>, path: PathBuf, detach_tab: Option<u64>) {
    thread::spawn(move || {
        let launched = std::env::current_exe().and_then(|exe| Command::new(exe).arg(path).spawn());
        if let Err(error) = launched {
            let _ = tx.send(FsMessage::Notice {
                text: format!("No se pudo abrir una ventana nueva: {error}"),
                is_error: true,
            });
            ctx.request_repaint();
        } else if let Some(tab_id) = detach_tab {
            let _ = tx.send(FsMessage::TabDetached { tab_id });
            ctx.request_repaint();
        }
    });
}

/// Abre un archivo con la aplicación predeterminada de Windows sin bloquear la UI.
pub fn spawn_open_path(ctx: egui::Context, tx: Sender<FsMessage>, path: PathBuf) {
    thread::spawn(move || {
        let error = crate::shell::open_path_native(&path).err();
        let _ = tx.send(FsMessage::OpenFinished { error });
        ctx.request_repaint();
    });
}

/// Copia o mueve una selección a otra carpeta, resolviendo conflictos de nombre.
pub fn spawn_copy_move(ctx: egui::Context, tx: Sender<FsMessage>, request: TransferRequest) {
    thread::spawn(move || {
        let op_id = request.op_id;
        let telemetry = request.telemetry.clone();
        let ui_suspended = request.ui_suspended.clone();
        let in_flight = request.in_flight.clone();
        let batch_failures = request.batch_failures.clone();
        let outcome = run_transfer(&ctx, &tx, request, None);

        telemetry.finish();
        if outcome.error.is_some() || !outcome.errors.is_empty() {
            batch_failures.fetch_add(1, Ordering::Relaxed);
        }
        in_flight.fetch_sub(1, Ordering::AcqRel);

        let _ = tx.send(FsMessage::OperationFinished { op_id, outcome });
        if !ui_suspended.load(Ordering::Relaxed) {
            ctx.request_repaint();
        }
    });
}

/// Envía la selección a la Papelera de reciclaje con `trash::delete_all`.
pub fn spawn_trash(ctx: egui::Context, tx: Sender<FsMessage>, op_id: u64, paths: Vec<PathBuf>) {
    thread::spawn(move || {
        let outcome = run_trash(&ctx, &tx, op_id, paths);
        let _ = tx.send(FsMessage::OperationFinished { op_id, outcome });
        ctx.request_repaint();
    });
}

/// Elimina permanentemente (sin papelera) la selección.
pub fn spawn_delete_permanent(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    op_id: u64,
    paths: Vec<PathBuf>,
) {
    thread::spawn(move || {
        let outcome = run_delete_permanent(&ctx, &tx, op_id, paths);
        let _ = tx.send(FsMessage::OperationFinished { op_id, outcome });
        ctx.request_repaint();
    });
}

/// Renombra un único elemento dentro de su carpeta.
pub fn spawn_rename(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    op_id: u64,
    source: PathBuf,
    new_name: String,
) {
    thread::spawn(move || {
        let outcome = run_rename(&source, new_name);
        let _ = tx.send(FsMessage::OperationFinished { op_id, outcome });
        ctx.request_repaint();
    });
}

/// Crea una carpeta nueva.
pub fn spawn_create_folder(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    op_id: u64,
    parent: PathBuf,
    name: String,
) {
    thread::spawn(move || {
        let outcome = run_create_folder(&parent, name);
        let _ = tx.send(FsMessage::OperationFinished { op_id, outcome });
        ctx.request_repaint();
    });
}

/// Crea un archivo vacío y avisa al hilo principal con la ruta resultante.
pub fn spawn_create_file(ctx: egui::Context, tx: Sender<FsMessage>, request_id: u64, parent: PathBuf, name: String) {
    thread::spawn(move || {
        let path = parent.join(&name);
        let result = create_empty_file(&parent, &name);
        let _ = tx.send(FsMessage::FileCreated { request_id, path, result });
        ctx.request_repaint();
    });
}

fn create_empty_file(parent: &Path, name: &str) -> std::io::Result<()> {
    validate_entry_name(name).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let path = parent.join(name);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to_fs_path(&path))
        .map(|_| ())
}

/// Copia texto (normalmente rutas) al portapapeles del sistema.
pub fn spawn_copy_text(ctx: egui::Context, tx: Sender<FsMessage>, text: String) {
    thread::spawn(move || {
        let error = match arboard::Clipboard::new() {
            Ok(mut clipboard) => clipboard
                .set_text(text)
                .err()
                .map(|err| format!("No se pudo copiar al portapapeles: {err}")),
            Err(err) => Some(format!("No se pudo abrir el portapapeles: {err}")),
        };

        if let Some(error) = error {
            let _ = tx.send(FsMessage::Notice {
                text: error,
                is_error: true,
            });
            ctx.request_repaint();
        }
    });
}

/// Valida un nombre de archivo/carpeta antes de enviarlo al trabajador.
pub fn validate_entry_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("El nombre no puede estar vacío.".to_owned());
    }
    if name == "." || name == ".." {
        return Err("Ese nombre no es válido.".to_owned());
    }
    if name
        .chars()
        .any(|ch| matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Err("El nombre contiene caracteres no permitidos: < > : \" / \\ | ? *".to_owned());
    }
    if name.chars().any(char::is_control) {
        return Err("El nombre contiene caracteres de control.".to_owned());
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err("El nombre no puede terminar en espacio ni en punto.".to_owned());
    }

    Ok(())
}

fn run_transfer(
    ctx: &egui::Context,
    tx: &Sender<FsMessage>,
    request: TransferRequest,
    auto_conflict: Option<ConflictChoice>,
) -> OperationOutcome {
    let TransferRequest {
        op_id,
        sources,
        target_dir,
        mode,
        cancel,
        pause,
        telemetry,
        ui_suspended,
        ..
    } = request;

    let mut refresh_dirs = Vec::new();
    push_unique_path(&mut refresh_dirs, target_dir.clone());
    for source in &sources {
        if let Some(parent) = source.parent() {
            push_unique_path(&mut refresh_dirs, parent.to_path_buf());
        }
    }

    if sources.is_empty() {
        return OperationOutcome::success("No se seleccionó nada.", refresh_dirs);
    }

    let target_metadata = match fs::metadata(to_fs_path(&target_dir)) {
        Ok(metadata) => metadata,
        Err(err) => {
            return OperationOutcome::failure(
                format!(
                    "No se pudo abrir el destino «{}»: {}",
                    target_dir.display(),
                    friendly_reason(&err)
                ),
                refresh_dirs,
            );
        }
    };
    if !target_metadata.is_dir() {
        return OperationOutcome::failure(
            format!("El destino «{}» no es una carpeta.", target_dir.display()),
            refresh_dirs,
        );
    }

    let mut session = TransferContext::new(ctx, tx, op_id, cancel, pause, telemetry, ui_suspended);
    session.auto_conflict = auto_conflict;
    let mut errors = Vec::new();
    let mut source_info = Vec::new();
    let mut total_items = 0usize;
    let mut total_bytes = 0u64;

    for source in &sources {
        match fs::symlink_metadata(to_fs_path(source)) {
            Ok(metadata) => {
                let Some((items, bytes)) = scan_tree(source, &metadata, &session.cancel) else {
                    return cancelled_outcome(refresh_dirs, errors);
                };
                total_items = total_items.saturating_add(items);
                total_bytes = total_bytes.saturating_add(bytes);
                source_info.push((source.clone(), items, bytes, metadata.is_dir()));
            }
            Err(err) => push_error(
                &mut errors,
                format!(
                    "No se encontró «{}»: {}",
                    source.display(),
                    friendly_reason(&err)
                ),
            ),
        }
    }

    if source_info.is_empty() {
        return OperationOutcome {
            summary: String::new(),
            error: Some("No se pudo procesar ningún elemento.".to_owned()),
            errors,
            refresh_dirs,
            cancelled: false,
            undo: None,
        };
    }

    session.set_totals(total_items, total_bytes);
    session.emit(true);

    let mut successes = 0usize;
    let mut skipped = 0usize;
    let mut cancelled = false;
    let mut copied_entries: Vec<(Option<PathBuf>, PathBuf)> = Vec::new();
    let mut moved_pairs = Vec::new();

    for (source, items, bytes, is_dir) in source_info {
        if session.cancelled() {
            cancelled = true;
            break;
        }

        if mode == TransferMode::Move
            && source
                .parent()
                .is_some_and(|parent| same_path(parent, &target_dir))
        {
            skipped += 1;
            session.advance_items(items);
            session.add_bytes(bytes);
            continue;
        }

        if is_dir && target_is_inside_source(&target_dir, &source) {
            push_error(
                &mut errors,
                format!(
                    "No se puede copiar o mover «{}» dentro de sí mismo.",
                    source.display()
                ),
            );
            session.advance_items(items);
            session.add_bytes(bytes);
            continue;
        }

        let Some(source_name) = source.file_name() else {
            push_error(
                &mut errors,
                format!("No se pudo determinar el nombre de «{}».", source.display()),
            );
            session.advance_items(items);
            session.add_bytes(bytes);
            continue;
        };
        let destination = target_dir.join(source_name);
        if same_path(&source, &destination) {
            push_error(
                &mut errors,
                format!("No se puede copiar «{}» sobre sí mismo.", source.display()),
            );
            session.advance_items(items);
            session.add_bytes(bytes);
            continue;
        }

        let errors_before = errors.len();
        let mut record = TransferRecord::default();
        let result = match mode {
            TransferMode::Copy => copy_tree(
                &mut session,
                &source,
                &destination,
                &mut errors,
                Some(&mut record),
            ),
            TransferMode::Move => move_tree(
                &mut session,
                &source,
                &destination,
                items,
                bytes,
                &mut errors,
                Some(&mut record),
            ),
        };

        match result {
            TreeResult::Completed => {
                if errors.len() == errors_before {
                    successes += 1;
                    if record.created
                        && !record.overwrote
                        && let Some(destination) = record.destination
                    {
                        match mode {
                            TransferMode::Copy => {
                                copied_entries.push((Some(source.clone()), destination));
                            }
                            TransferMode::Move => {
                                moved_pairs.push((source.clone(), destination));
                            }
                        }
                    }
                }
            }
            TreeResult::Skipped => {}
            TreeResult::Cancelled => {
                cancelled = true;
                break;
            }
            TreeResult::Failed => {}
        }
    }

    session.finish(cancelled);

    let summary = if cancelled {
        let mut text = "Operación cancelada.".to_owned();
        if successes > 0 {
            text.push_str(&format!(
                " · {} elemento(s) completado(s) antes de cancelar",
                successes
            ));
        }
        text
    } else if successes == 0 && !errors.is_empty() {
        "No se completó ninguna operación.".to_owned()
    } else if successes == 0 {
        match mode {
            TransferMode::Copy => "No se copió ningún elemento.".to_owned(),
            TransferMode::Move => "No se movió ningún elemento.".to_owned(),
        }
    } else {
        match mode {
            TransferMode::Copy => count_action(successes, "Copiado", "Copiados"),
            TransferMode::Move => count_action(successes, "Movido", "Movidos"),
        }
    };

    let mut summary = summary;
    if skipped > 0 {
        summary.push_str(&format!(" · {} ya estaba(n) en el destino", skipped));
    }
    if session.skipped_conflicts > 0 {
        summary.push_str(&format!(
            " · {} omitido(s) por conflicto",
            session.skipped_conflicts
        ));
    }
    if session.kept_both > 0 {
        summary.push_str(&format!(
            " · {} mantenido(s) con un nombre nuevo",
            session.kept_both
        ));
    }

    let undo = match mode {
        TransferMode::Copy if !copied_entries.is_empty() => Some(UndoAction::CopyBatch {
            entries: copied_entries,
        }),
        TransferMode::Move if !moved_pairs.is_empty() => {
            Some(UndoAction::MoveBatch { pairs: moved_pairs })
        }
        _ => None,
    };

    OperationOutcome {
        summary,
        error: None,
        errors,
        refresh_dirs,
        cancelled,
        undo,
    }
}

fn cancelled_outcome(refresh_dirs: Vec<PathBuf>, errors: Vec<String>) -> OperationOutcome {
    OperationOutcome {
        summary: "Operación cancelada.".to_owned(),
        error: None,
        errors,
        refresh_dirs,
        cancelled: true,
        undo: None,
    }
}

/// Deshace un movimiento: las parejas son `(original_src, actual_dst)` y se
/// mueven de vuelta de `actual_dst` a `original_src` sin sobrescribir.
#[allow(dead_code)]
pub(crate) fn undo_move_pairs(
    pairs: Vec<(PathBuf, PathBuf)>,
) -> Result<(usize, Vec<String>, Vec<PathBuf>), String> {
    let mut moved = 0usize;
    let mut errors = Vec::new();
    let mut refresh_dirs = Vec::new();

    for (original_src, actual_dst) in pairs.into_iter().rev() {
        for path in [&original_src, &actual_dst] {
            if let Some(parent) = path.parent() {
                push_unique_path(&mut refresh_dirs, parent.to_path_buf());
            }
        }

        if fs::symlink_metadata(to_fs_path(&actual_dst)).is_err() {
            push_error(
                &mut errors,
                format!("«{}» ya no existe.", actual_dst.display()),
            );
            continue;
        }
        if !same_path(&actual_dst, &original_src)
            && fs::symlink_metadata(to_fs_path(&original_src)).is_ok()
        {
            push_error(
                &mut errors,
                format!(
                    "No se puede restaurar «{}»: «{}» ya existe.",
                    original_src.display(),
                    actual_dst.display()
                ),
            );
            continue;
        }

        match move_path_no_overwrite(&actual_dst, &original_src) {
            Ok(()) => moved += 1,
            Err(error) => push_error(&mut errors, error),
        }
    }

    Ok((moved, errors, refresh_dirs))
}

fn run_trash(
    ctx: &egui::Context,
    tx: &Sender<FsMessage>,
    op_id: u64,
    paths: Vec<PathBuf>,
) -> OperationOutcome {
    let mut refresh_dirs = Vec::new();
    for path in &paths {
        if let Some(parent) = path.parent() {
            push_unique_path(&mut refresh_dirs, parent.to_path_buf());
        }
    }

    let mut errors = Vec::new();
    let mut existing = Vec::new();
    for path in paths {
        match fs::symlink_metadata(to_fs_path(&path)) {
            Ok(_) => existing.push(path),
            Err(err) => push_error(
                &mut errors,
                format!(
                    "No se encontró «{}»: {}",
                    path.display(),
                    friendly_reason(&err)
                ),
            ),
        }
    }

    if existing.is_empty() {
        return OperationOutcome {
            summary: String::new(),
            error: Some("No hay elementos que enviar a la papelera.".to_owned()),
            errors,
            refresh_dirs,
            cancelled: false,
            undo: None,
        };
    }

    let _ = tx.send(FsMessage::OperationProgress {
        op_id,
        done: 0,
        total: 0,
        bytes_done: 0,
        bytes_total: 0,
        bytes_per_sec: 0.0,
        current_file: PathBuf::new(),
    });
    ctx.request_repaint();

    match trash::delete_all(&existing) {
        Ok(()) => {
            let mut summary = count_action(existing.len(), "Enviado", "Enviados");
            summary.push_str(" a la papelera");
            OperationOutcome {
                summary,
                error: None,
                errors,
                refresh_dirs,
                cancelled: false,
                undo: Some(UndoAction::TrashBatch {
                    paths: existing,
                    deleted_at: unix_now(),
                }),
            }
        }
        Err(err) => OperationOutcome {
            summary: String::new(),
            error: Some(format!("No se pudo enviar a la papelera: {err}")),
            errors,
            refresh_dirs,
            cancelled: false,
            undo: None,
        },
    }
}

fn run_delete_permanent(
    ctx: &egui::Context,
    tx: &Sender<FsMessage>,
    op_id: u64,
    paths: Vec<PathBuf>,
) -> OperationOutcome {
    let mut refresh_dirs = Vec::new();
    let mut to_delete = Vec::new();
    let mut total = 0usize;
    let mut errors = Vec::new();

    for path in paths {
        if let Some(parent) = path.parent() {
            push_unique_path(&mut refresh_dirs, parent.to_path_buf());
        }
        match fs::symlink_metadata(to_fs_path(&path)) {
            Ok(metadata) => {
                let items = count_items(&path, &metadata);
                total = total.saturating_add(items);
                to_delete.push((path, items));
            }
            Err(err) => push_error(
                &mut errors,
                format!(
                    "No se encontró «{}»: {}",
                    path.display(),
                    friendly_reason(&err)
                ),
            ),
        }
    }

    if to_delete.is_empty() {
        return OperationOutcome {
            summary: String::new(),
            error: Some("No hay elementos que eliminar.".to_owned()),
            errors,
            refresh_dirs,
            cancelled: false,
            undo: None,
        };
    }

    let mut progress = Progress::new(ctx, tx, op_id, total);
    let mut deleted = 0usize;

    for (path, items) in to_delete {
        match remove_any(&path) {
            Ok(()) => deleted += 1,
            Err(err) => push_error(
                &mut errors,
                format!(
                    "No se pudo eliminar «{}»: {}",
                    path.display(),
                    friendly_reason(&err)
                ),
            ),
        }
        progress.advance(items);
    }
    progress.finish();

    let mut summary = if deleted == 0 && !errors.is_empty() {
        "No se eliminó ningún elemento.".to_owned()
    } else {
        count_action(deleted, "Eliminado", "Eliminados")
    };
    summary.push_str(" permanentemente");

    OperationOutcome {
        summary,
        error: None,
        errors,
        refresh_dirs,
        cancelled: false,
        undo: None,
    }
}

fn run_rename(source: &Path, new_name: String) -> OperationOutcome {
    let refresh_dirs = source
        .parent()
        .map(|parent| vec![parent.to_path_buf()])
        .unwrap_or_default();

    if let Err(error) = validate_entry_name(&new_name) {
        return OperationOutcome::failure(error, refresh_dirs);
    }

    let Some(parent) = source.parent() else {
        return OperationOutcome::failure(
            "No se pudo determinar la carpeta del elemento.".to_owned(),
            refresh_dirs,
        );
    };
    let destination = parent.join(&new_name);

    if destination == source {
        return OperationOutcome::success("El nombre no ha cambiado.", refresh_dirs);
    }

    let same_name_ignoring_case = source
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(&new_name));
    let source_fs = to_fs_path(source);
    let destination_fs = to_fs_path(&destination);
    if fs::symlink_metadata(&destination_fs).is_ok() && !same_name_ignoring_case {
        return OperationOutcome::failure(
            format!("Ya existe «{}».", destination.display()),
            refresh_dirs,
        );
    }

    match fs::rename(&source_fs, &destination_fs) {
        Ok(()) => {
            let mut outcome =
                OperationOutcome::success(format!("Renombrado a «{new_name}»."), refresh_dirs);
            outcome.undo = Some(UndoAction::RenameBatch {
                pairs: vec![(source.to_path_buf(), destination)],
            });
            outcome
        }
        Err(err) => OperationOutcome::failure(
            format!(
                "No se pudo renombrar «{}»: {}",
                source.display(),
                friendly_reason(&err)
            ),
            refresh_dirs,
        ),
    }
}

fn run_create_folder(parent: &Path, name: String) -> OperationOutcome {
    let refresh_dirs = vec![parent.to_path_buf()];

    if let Err(error) = validate_entry_name(&name) {
        return OperationOutcome::failure(error, refresh_dirs);
    }

    let destination = parent.join(&name);
    let destination_fs = to_fs_path(&destination);
    if fs::symlink_metadata(&destination_fs).is_ok() {
        return OperationOutcome::failure(
            format!("Ya existe «{}».", destination.display()),
            refresh_dirs,
        );
    }

    match fs::create_dir(&destination_fs) {
        Ok(()) => {
            let mut outcome =
                OperationOutcome::success(format!("Carpeta «{name}» creada."), refresh_dirs);
            outcome.undo = Some(UndoAction::CreateBatch {
                entries: vec![CreateEntry {
                    path: destination,
                    is_dir: true,
                }],
            });
            outcome
        }
        Err(err) => OperationOutcome::failure(
            format!(
                "No se pudo crear «{}»: {}",
                destination.display(),
                friendly_reason(&err)
            ),
            refresh_dirs,
        ),
    }
}

struct TransferContext<'a> {
    ctx: &'a egui::Context,
    tx: &'a Sender<FsMessage>,
    op_id: u64,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    done_items: usize,
    total_items: usize,
    bytes_done: u64,
    total_bytes: u64,
    bytes_per_sec: f64,
    current_file: PathBuf,
    last_emit: Instant,
    last_speed_time: Instant,
    last_speed_bytes: u64,
    telemetry: Arc<TransferTelemetry>,
    ui_suspended: Arc<AtomicBool>,
    auto_conflict: Option<ConflictChoice>,
    apply_to_all: Option<ConflictChoice>,
    skipped_conflicts: usize,
    kept_both: usize,
}

impl<'a> TransferContext<'a> {
    fn new(
        ctx: &'a egui::Context,
        tx: &'a Sender<FsMessage>,
        op_id: u64,
        cancel: Arc<AtomicBool>,
        pause: Arc<AtomicBool>,
        telemetry: Arc<TransferTelemetry>,
        ui_suspended: Arc<AtomicBool>,
    ) -> Self {
        let now = Instant::now();
        Self {
            ctx,
            tx,
            op_id,
            cancel,
            pause,
            done_items: 0,
            total_items: 0,
            bytes_done: 0,
            total_bytes: 0,
            bytes_per_sec: 0.0,
            current_file: PathBuf::new(),
            last_emit: now.checked_sub(PROGRESS_INTERVAL).unwrap_or(now),
            last_speed_time: now,
            last_speed_bytes: 0,
            telemetry,
            ui_suspended,
            auto_conflict: None,
            apply_to_all: None,
            skipped_conflicts: 0,
            kept_both: 0,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn set_totals(&mut self, items: usize, bytes: u64) {
        self.total_items = items;
        self.total_bytes = bytes;
    }

    fn advance_items(&mut self, amount: usize) {
        self.done_items = self.done_items.saturating_add(amount);
        self.emit(false);
    }

    fn add_bytes(&mut self, amount: u64) {
        self.bytes_done = self.bytes_done.saturating_add(amount);
        self.emit(false);
    }

    fn set_current(&mut self, path: &Path) {
        self.current_file = path.to_path_buf();
    }

    fn finish(&mut self, cancelled: bool) {
        if !cancelled {
            self.done_items = self.done_items.max(self.total_items);
            self.bytes_done = self.bytes_done.max(self.total_bytes);
        }
        self.emit(true);
    }

    fn emit(&mut self, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_emit) < PROGRESS_INTERVAL {
            return;
        }

        let elapsed = now.duration_since(self.last_speed_time).as_secs_f64();
        if elapsed >= 0.05 {
            let delta = self.bytes_done.saturating_sub(self.last_speed_bytes);
            self.bytes_per_sec = delta as f64 / elapsed;
            self.last_speed_bytes = self.bytes_done;
            self.last_speed_time = now;
        }
        self.last_emit = now;

        let _ = self.tx.send(FsMessage::OperationProgress {
            op_id: self.op_id,
            done: self.done_items,
            total: self.total_items,
            bytes_done: self.bytes_done,
            bytes_total: self.total_bytes,
            bytes_per_sec: self.bytes_per_sec,
            current_file: self.current_file.clone(),
        });
        self.telemetry
            .update(self.bytes_done, self.total_bytes.max(1));
        if !self.ui_suspended.load(Ordering::Relaxed) {
            self.ctx.request_repaint();
        }
    }

    fn resolve_conflict(&mut self, info: ConflictInfo) -> ConflictChoice {
        if let Some(choice) = self.apply_to_all {
            self.note_conflict_choice(choice);
            return choice;
        }
        if let Some(choice) = self.auto_conflict {
            self.note_conflict_choice(choice);
            return choice;
        }

        let (response_tx, response_rx) = mpsc::channel();
        if self
            .tx
            .send(FsMessage::ConflictRequest {
                op_id: self.op_id,
                info,
                response: response_tx,
            })
            .is_err()
        {
            return ConflictChoice::Cancel;
        }
        self.emit(true);

        loop {
            if self.cancelled() {
                return ConflictChoice::Cancel;
            }

            match response_rx.recv_timeout(CONFLICT_POLL_INTERVAL) {
                Ok(response) => {
                    if response.choice == ConflictChoice::Cancel {
                        return ConflictChoice::Cancel;
                    }
                    if response.apply_to_all {
                        self.apply_to_all = Some(response.choice);
                    }
                    self.note_conflict_choice(response.choice);
                    return response.choice;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => self.emit(false),
                Err(mpsc::RecvTimeoutError::Disconnected) => return ConflictChoice::Cancel,
            }
        }
    }

    fn note_conflict_choice(&mut self, choice: ConflictChoice) {
        match choice {
            ConflictChoice::Skip => self.skipped_conflicts += 1,
            ConflictChoice::KeepBoth => self.kept_both += 1,
            _ => {}
        }
    }

    fn skip_tree(&mut self, source: &Path, metadata: &fs::Metadata) {
        if let Some((items, bytes)) = scan_tree(source, metadata, &self.cancel) {
            self.advance_items(items);
            self.add_bytes(bytes);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TreeResult {
    Completed,
    Skipped,
    Cancelled,
    Failed,
}

#[derive(Default)]
struct TransferRecord {
    destination: Option<PathBuf>,
    created: bool,
    overwrote: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyStatus {
    Completed,
    Cancelled,
}

fn scan_tree(path: &Path, metadata: &fs::Metadata, cancel: &AtomicBool) -> Option<(usize, u64)> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if is_reparse_point(metadata) {
        return Some(if is_dir_reparse_point(metadata) {
            (1, 0)
        } else {
            (1, metadata.len())
        });
    }
    if !metadata.is_dir() {
        return Some((1, metadata.len()));
    }

    let mut items = 1usize;
    let mut bytes = 0u64;
    if let Ok(entries) = fs::read_dir(to_fs_path(path)) {
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let child = path.join(entry.file_name());
            match fs::symlink_metadata(to_fs_path(&child)) {
                Ok(metadata) => {
                    let (child_items, child_bytes) = scan_tree(&child, &metadata, cancel)?;
                    items = items.saturating_add(child_items);
                    bytes = bytes.saturating_add(child_bytes);
                }
                Err(_) => items = items.saturating_add(1),
            }
        }
    }

    Some((items, bytes))
}

fn count_items(path: &Path, metadata: &fs::Metadata) -> usize {
    let cancel = AtomicBool::new(false);
    scan_tree(path, metadata, &cancel)
        .map(|(items, _)| items)
        .unwrap_or(1)
}

/// Progreso simple por número de elementos para papelera, borrado y otras
/// operaciones que no transfieren bytes.
struct Progress<'a> {
    ctx: &'a egui::Context,
    tx: &'a Sender<FsMessage>,
    op_id: u64,
    done: usize,
    total: usize,
    last_emit: Instant,
}

impl<'a> Progress<'a> {
    fn new(ctx: &'a egui::Context, tx: &'a Sender<FsMessage>, op_id: u64, total: usize) -> Self {
        let mut progress = Self {
            ctx,
            tx,
            op_id,
            done: 0,
            total,
            last_emit: Instant::now()
                .checked_sub(PROGRESS_INTERVAL)
                .unwrap_or_else(Instant::now),
        };
        progress.emit();
        progress
    }

    fn advance(&mut self, amount: usize) {
        self.done = self.done.saturating_add(amount);
        if self.last_emit.elapsed() >= PROGRESS_INTERVAL {
            self.emit();
        }
    }

    fn finish(&mut self) {
        self.done = self.done.max(self.total);
        self.emit();
    }

    fn emit(&mut self) {
        self.last_emit = Instant::now();
        let _ = self.tx.send(FsMessage::OperationProgress {
            op_id: self.op_id,
            done: self.done,
            total: self.total,
            bytes_done: 0,
            bytes_total: 0,
            bytes_per_sec: 0.0,
            current_file: PathBuf::new(),
        });
        self.ctx.request_repaint();
    }
}

fn copy_tree(
    session: &mut TransferContext<'_>,
    source: &Path,
    destination: &Path,
    errors: &mut Vec<String>,
    mut record: Option<&mut TransferRecord>,
) -> TreeResult {
    if session.cancelled() {
        return TreeResult::Cancelled;
    }

    let metadata = match fs::symlink_metadata(to_fs_path(source)) {
        Ok(metadata) => metadata,
        Err(err) => {
            push_error(
                errors,
                format!(
                    "No se pudo leer «{}»: {}",
                    source.display(),
                    friendly_reason(&err)
                ),
            );
            return TreeResult::Failed;
        }
    };
    session.set_current(source);

    if is_reparse_point(&metadata) {
        if is_dir_reparse_point(&metadata) {
            eprintln!(
                "yex: se omite la carpeta enlazada «{}» durante la copia",
                source.display()
            );
            session.advance_items(1);
        } else {
            eprintln!(
                "yex: se omite el enlace simbólico «{}» durante la copia",
                source.display()
            );
            session.advance_items(1);
        }
        return TreeResult::Skipped;
    }

    if metadata.is_dir() {
        let mut target = destination.to_path_buf();
        let is_top_level = record.is_some();
        let mut created_target = false;
        if fs::symlink_metadata(to_fs_path(&target)).is_ok() {
            let target_is_dir = fs::metadata(to_fs_path(&target))
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false);
            if !target_is_dir {
                let choice = session.resolve_conflict(conflict_info(source, &target, &metadata));
                match choice {
                    ConflictChoice::Skip => {
                        session.skip_tree(source, &metadata);
                        return TreeResult::Skipped;
                    }
                    ConflictChoice::Cancel => return TreeResult::Cancelled,
                    ConflictChoice::Replace => {
                        if let Some(record) = record.as_deref_mut() {
                            record.overwrote = true;
                        }
                        if let Err(err) = remove_any(&target) {
                            push_error(
                                errors,
                                format!(
                                    "No se pudo reemplazar «{}»: {}",
                                    target.display(),
                                    friendly_reason(&err)
                                ),
                            );
                            session.skip_tree(source, &metadata);
                            return TreeResult::Failed;
                        }
                        if let Err(err) = fs::create_dir(to_fs_path(&target)) {
                            push_error(
                                errors,
                                format!(
                                    "No se pudo crear «{}»: {}",
                                    target.display(),
                                    friendly_reason(&err)
                                ),
                            );
                            session.skip_tree(source, &metadata);
                            return TreeResult::Failed;
                        }
                    }
                    ConflictChoice::KeepBoth => {
                        target = keep_both_destination(&target, true);
                        if let Some(record) = record.as_deref_mut() {
                            record.destination = Some(target.clone());
                            record.created = true;
                        }
                        if let Err(err) = fs::create_dir(to_fs_path(&target)) {
                            push_error(
                                errors,
                                format!(
                                    "No se pudo crear «{}»: {}",
                                    target.display(),
                                    friendly_reason(&err)
                                ),
                            );
                            session.skip_tree(source, &metadata);
                            return TreeResult::Failed;
                        }
                        created_target = true;
                    }
                }
            } else if let Some(record) = record.as_deref_mut() {
                // Copiar sobre una carpeta existente fusiona el contenido.
                record.overwrote = true;
            }
        } else {
            if let Some(record) = record.as_deref_mut() {
                record.destination = Some(target.clone());
                record.created = true;
            }
            if let Err(err) = fs::create_dir(to_fs_path(&target)) {
                push_error(
                    errors,
                    format!(
                        "No se pudo crear «{}»: {}",
                        target.display(),
                        friendly_reason(&err)
                    ),
                );
                return TreeResult::Failed;
            }
            created_target = true;
        }
        session.advance_items(1);

        let entries = match fs::read_dir(to_fs_path(source)) {
            Ok(entries) => entries,
            Err(err) => {
                push_error(
                    errors,
                    format!(
                        "No se pudo leer «{}»: {}",
                        source.display(),
                        friendly_reason(&err)
                    ),
                );
                return TreeResult::Failed;
            }
        };

        let mut success = true;
        for entry in entries {
            if session.cancelled() {
                if created_target && is_top_level {
                    let _ = remove_any(&target);
                }
                return TreeResult::Cancelled;
            }
            match entry {
                Ok(entry) => {
                    let child_source = source.join(entry.file_name());
                    let child_destination = target.join(entry.file_name());
                    match copy_tree(session, &child_source, &child_destination, errors, None) {
                        TreeResult::Completed | TreeResult::Skipped => {}
                        TreeResult::Cancelled => {
                            if created_target && is_top_level {
                                let _ = remove_any(&target);
                            }
                            return TreeResult::Cancelled;
                        }
                        TreeResult::Failed => success = false,
                    }
                }
                Err(err) => {
                    push_error(
                        errors,
                        format!(
                            "No se pudo recorrer «{}»: {}",
                            source.display(),
                            friendly_reason(&err)
                        ),
                    );
                    success = false;
                }
            }
        }

        if success {
            TreeResult::Completed
        } else {
            TreeResult::Failed
        }
    } else {
        let mut target = destination.to_path_buf();
        if fs::symlink_metadata(to_fs_path(&target)).is_ok() {
            let choice = session.resolve_conflict(conflict_info(source, &target, &metadata));
            match choice {
                ConflictChoice::Skip => {
                    session.add_bytes(metadata.len());
                    session.advance_items(1);
                    return TreeResult::Skipped;
                }
                ConflictChoice::Cancel => return TreeResult::Cancelled,
                ConflictChoice::Replace => {
                    if let Some(record) = record.as_deref_mut() {
                        record.overwrote = true;
                    }
                    if fs::metadata(to_fs_path(&target))
                        .map(|metadata| metadata.is_dir())
                        .unwrap_or(false)
                        && let Err(err) = remove_any(&target)
                    {
                        push_error(
                            errors,
                            format!(
                                "No se pudo reemplazar «{}»: {}",
                                target.display(),
                                friendly_reason(&err)
                            ),
                        );
                        session.skip_tree(source, &metadata);
                        return TreeResult::Failed;
                    }
                }
                ConflictChoice::KeepBoth => {
                    target = keep_both_destination(&target, false);
                    if let Some(record) = record.as_deref_mut() {
                        record.destination = Some(target.clone());
                        record.created = true;
                    }
                }
            }
        } else if let Some(record) = record {
            record.destination = Some(target.clone());
            record.created = true;
        }

        if same_path(source, &target) {
            push_error(
                errors,
                format!("No se puede copiar «{}» sobre sí mismo.", source.display()),
            );
            session.add_bytes(metadata.len());
            session.advance_items(1);
            return TreeResult::Failed;
        }

        session.set_current(source);
        let cancel = session.cancel.clone();
        let pause = session.pause.clone();
        match copy_file_chunked(source, &target, &cancel, &pause, |bytes| {
            session.add_bytes(bytes);
        }) {
            Ok(CopyStatus::Completed) => {
                session.advance_items(1);
                TreeResult::Completed
            }
            Ok(CopyStatus::Cancelled) => {
                session.cancel.store(true, Ordering::Relaxed);
                TreeResult::Cancelled
            }
            Err(err) => {
                push_error(
                    errors,
                    format!(
                        "No se pudo copiar «{}»: {}",
                        source.display(),
                        friendly_reason(&err)
                    ),
                );
                TreeResult::Failed
            }
        }
    }
}

fn move_tree(
    session: &mut TransferContext<'_>,
    source: &Path,
    destination: &Path,
    items: usize,
    bytes: u64,
    errors: &mut Vec<String>,
    mut record: Option<&mut TransferRecord>,
) -> TreeResult {
    if session.cancelled() {
        return TreeResult::Cancelled;
    }

    let destination_fs = to_fs_path(destination);
    let destination_existed = fs::symlink_metadata(&destination_fs).is_ok();
    if !destination_existed
        && same_volume(source, destination)
        && fs::rename(to_fs_path(source), &destination_fs).is_ok()
    {
        if let Some(record) = record.as_deref_mut() {
            record.destination = Some(destination.to_path_buf());
            record.created = true;
            record.overwrote = false;
        }
        session.advance_items(items);
        session.add_bytes(bytes);
        return TreeResult::Completed;
    }

    let skipped_before = session.skipped_conflicts;
    let errors_before = errors.len();
    let result = copy_tree(session, source, destination, errors, record);
    if result != TreeResult::Completed {
        return result;
    }

    if session.skipped_conflicts > skipped_before || errors.len() > errors_before {
        push_error(
            errors,
            format!(
                "Se copió «{}», pero el original se conserva porque hubo elementos omitidos o errores.",
                source.display()
            ),
        );
        return TreeResult::Completed;
    }

    match remove_any(source) {
        Ok(()) => TreeResult::Completed,
        Err(err) => {
            push_error(
                errors,
                format!(
                    "Se copió «{}», pero no se pudo eliminar el original: {}",
                    source.display(),
                    friendly_reason(&err)
                ),
            );
            TreeResult::Failed
        }
    }
}

fn remove_any(path: &Path) -> io::Result<()> {
    let fs_path = to_fs_path(path);
    let metadata = fs::symlink_metadata(&fs_path)?;
    if is_dir_reparse_point(&metadata) {
        fs::remove_dir(&fs_path)
    } else if is_reparse_point(&metadata) {
        fs::remove_file(&fs_path)
    } else if metadata.is_dir() {
        fs::remove_dir_all(&fs_path)
    } else {
        fs::remove_file(&fs_path)
    }
}

/// Elimina un archivo o una carpeta completa (incluido su contenido) creada
/// por una operación reversible.
pub(crate) fn remove_any_path(path: &Path) -> io::Result<()> {
    remove_any(path)
}

/// Copia un archivo o carpeta recursivamente sin sobrescribir el destino.
pub(crate) fn copy_path_no_overwrite(source: &Path, destination: &Path) -> Result<(), String> {
    if fs::symlink_metadata(to_fs_path(destination)).is_ok() {
        return Err(format!(
            "No se puede copiar «{}»: «{}» ya existe.",
            source.display(),
            destination.display()
        ));
    }
    copy_path_no_overwrite_inner(source, destination)
}

fn copy_path_no_overwrite_inner(source: &Path, destination: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(to_fs_path(source)).map_err(|error| {
        format!(
            "No se pudo leer «{}»: {}",
            source.display(),
            friendly_reason(&error)
        )
    })?;

    if is_dir_reparse_point(&metadata) {
        return Err(format!(
            "No se puede copiar «{}»: es una carpeta enlazada (punto de unión o símbolo).",
            source.display()
        ));
    }
    if is_reparse_point(&metadata) {
        return Err(format!(
            "No se puede copiar «{}»: es un enlace simbólico.",
            source.display()
        ));
    }

    if metadata.is_dir() {
        fs::create_dir(to_fs_path(destination)).map_err(|error| {
            format!(
                "No se pudo crear la carpeta «{}»: {error}",
                destination.display()
            )
        })?;
        let entries = match fs::read_dir(to_fs_path(source)) {
            Ok(entries) => entries,
            Err(error) => {
                let _ = remove_any(destination);
                return Err(format!(
                    "No se pudo leer la carpeta «{}»: {error}",
                    source.display()
                ));
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    let _ = remove_any(destination);
                    return Err(format!(
                        "No se pudo recorrer la carpeta «{}»: {error}",
                        source.display()
                    ));
                }
            };
            let child_source = source.join(entry.file_name());
            let child_destination = destination.join(entry.file_name());
            if let Err(error) = copy_path_no_overwrite_inner(&child_source, &child_destination) {
                let _ = remove_any(destination);
                return Err(error);
            }
        }
        Ok(())
    } else {
        let mut reader = fs::File::open(to_fs_path(source)).map_err(|error| {
            format!(
                "No se pudo abrir «{}»: {}",
                source.display(),
                friendly_reason(&error)
            )
        })?;
        let destination_fs = to_fs_path(destination);
        let mut writer = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination_fs)
            .map_err(|error| {
                format!(
                    "No se pudo crear «{}»: {error}",
                    destination.display()
                )
            })?;
        if let Err(error) = io::copy(&mut reader, &mut writer) {
            drop(writer);
            let _ = fs::remove_file(&destination_fs);
            return Err(format!(
                "No se pudo copiar «{}» a «{}»: {error}",
                source.display(),
                destination.display()
            ));
        }
        Ok(())
    }
}

/// Mueve un archivo o carpeta sin sobrescribir nunca el destino. En el mismo
/// volumen usa `fs::rename` solo si el destino no existe; entre volúmenes (o
/// si el renombrado falla) copia y elimina el origen.
pub(crate) fn move_path_no_overwrite(source: &Path, destination: &Path) -> Result<(), String> {
    let source_fs = to_fs_path(source);
    let destination_fs = to_fs_path(destination);
    fs::symlink_metadata(&source_fs).map_err(|error| {
        format!(
            "«{}» ya no existe: {}",
            source.display(),
            friendly_reason(&error)
        )
    })?;
    let destination_exists = fs::symlink_metadata(&destination_fs).is_ok();
    if same_path(source, destination) {
        return Ok(());
    }
    if destination_exists {
        return Err(format!(
            "No se puede mover «{}»: «{}» ya existe.",
            source.display(),
            destination.display()
        ));
    }
    if same_volume(source, destination) && fs::rename(&source_fs, &destination_fs).is_ok() {
        return Ok(());
    }

    copy_path_no_overwrite(source, destination)?;
    if let Err(error) = remove_any(source) {
        let _ = remove_any(destination);
        return Err(format!(
            "Se copió «{}», pero no se pudo eliminar el origen «{}»: {error}",
            source.display(),
            source.display()
        ));
    }
    Ok(())
}

fn copy_file_chunked<F>(
    source: &Path,
    destination: &Path,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    mut on_bytes: F,
) -> io::Result<CopyStatus>
where
    F: FnMut(u64),
{
    if cancel.load(Ordering::Relaxed) {
        return Ok(CopyStatus::Cancelled);
    }

    let source_fs = to_fs_path(source);
    let destination_fs = to_fs_path(destination);
    let mut reader = fs::File::open(&source_fs)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(CopyStatus::Cancelled);
    }
    let mut writer = fs::File::create(&destination_fs)?;
    let mut buffer = vec![0u8; COPY_BUFFER_SIZE];

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = fs::remove_file(&destination_fs);
            return Ok(CopyStatus::Cancelled);
        }

        while pause.load(Ordering::Relaxed) {
            if cancel.load(Ordering::Relaxed) {
                drop(writer);
                let _ = fs::remove_file(&destination_fs);
                return Ok(CopyStatus::Cancelled);
            }
            thread::sleep(Duration::from_millis(50));
        }

        let read = match reader.read(&mut buffer) {
            Ok(read) => read,
            Err(err) => {
                drop(writer);
                let _ = fs::remove_file(&destination_fs);
                return Err(err);
            }
        };
        if read == 0 {
            break;
        }

        if let Err(err) = writer.write_all(&buffer[..read]) {
            drop(writer);
            let _ = fs::remove_file(&destination_fs);
            return Err(err);
        }
        on_bytes(read as u64);
    }

    if cancel.load(Ordering::Relaxed) {
        drop(writer);
        let _ = fs::remove_file(&destination_fs);
        return Ok(CopyStatus::Cancelled);
    }

    if let Err(err) = writer.flush() {
        drop(writer);
        let _ = fs::remove_file(&destination_fs);
        return Err(err);
    }
    Ok(CopyStatus::Completed)
}

fn conflict_info(
    source: &Path,
    destination: &Path,
    source_metadata: &fs::Metadata,
) -> ConflictInfo {
    let destination_metadata = fs::symlink_metadata(to_fs_path(destination)).ok();
    ConflictInfo {
        source: source.to_path_buf(),
        destination: destination.to_path_buf(),
        source_size: if source_metadata.is_dir() {
            0
        } else {
            source_metadata.len()
        },
        destination_size: destination_metadata
            .as_ref()
            .map(
                |metadata| {
                    if metadata.is_dir() { 0 } else { metadata.len() }
                },
            )
            .unwrap_or(0),
        source_modified: source_metadata.modified().ok(),
        destination_modified: destination_metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok()),
    }
}

/// Genera `nombre (2).ext`, `nombre (3).ext`, etc. para «Mantener ambos».
pub(crate) fn keep_both_destination(destination: &Path, is_dir: bool) -> PathBuf {
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let original_name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "elemento".to_owned());

    let (stem, extension) = if is_dir {
        (original_name, None)
    } else {
        let stem = destination
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| original_name.clone());
        let extension = destination
            .extension()
            .map(|extension| extension.to_string_lossy().into_owned());
        (stem, extension)
    };

    for counter in 2..=10_000 {
        let candidate_name = match &extension {
            Some(extension) => format!("{stem} ({counter}).{extension}"),
            None => format!("{stem} ({counter})"),
        };
        let candidate = parent.join(candidate_name);
        if fs::symlink_metadata(to_fs_path(&candidate)).is_err() {
            return candidate;
        }
    }

    destination.to_path_buf()
}

fn target_is_inside_source(target_dir: &Path, source: &Path) -> bool {
    let source = fs::canonicalize(to_fs_path(source)).unwrap_or_else(|_| source.to_path_buf());
    let target = fs::canonicalize(to_fs_path(target_dir)).unwrap_or_else(|_| target_dir.to_path_buf());
    target.starts_with(&source)
}

#[cfg(windows)]
fn volume_label_from_api(path: &Path) -> Option<String> {
    let mut root: Vec<u16> = path.as_os_str().encode_wide().collect();
    if root.last() != Some(&u16::from(b'\\')) {
        root.push(u16::from(b'\\'));
    }
    root.push(0);

    let mut name = [0u16; 261];
    // SAFETY: `root` es UTF-16 terminado en nulo, `name` tiene capacidad `name.len()` y los punteros opcionales son nulos.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            name.as_mut_ptr(),
            u32::try_from(name.len()).unwrap_or(261),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };

    if ok == 0 {
        return None;
    }

    let end = name.iter().position(|ch| *ch == 0).unwrap_or(name.len());
    let label = String::from_utf16_lossy(&name[..end]).trim().to_owned();
    (!label.is_empty()).then_some(label)
}

#[cfg(not(windows))]
fn volume_label_from_api(_path: &Path) -> Option<String> {
    None
}

#[cfg(windows)]
fn disk_space_from_api(path: &Path) -> Option<(u64, u64)> {
    let root = volume_root_path(path)?;
    let wide: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    // SAFETY: `wide` es UTF-16 terminado en nulo y los tres punteros de salida apuntan a locales válidos.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            &mut total,
            &mut total_free,
        )
    };
    if ok != 0 {
        Some((total, available))
    } else {
        None
    }
}

#[cfg(not(windows))]
fn disk_space_from_api(_path: &Path) -> Option<(u64, u64)> {
    None
}

fn push_unique_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing| same_path(existing, &path)) {
        paths.push(path);
    }
}

fn count_action(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("{singular} 1 elemento")
    } else {
        format!("{plural} {count} elementos")
    }
}

fn push_error(errors: &mut Vec<String>, message: String) {
    if errors.len() < MAX_ERRORS {
        errors.push(message);
    }
}

fn read_directory(
    path: &Path,
    visibility: VisibilityOptions,
) -> Result<Vec<EntryInfo>, DirectoryError> {
    if network::is_unc_server_root(path) {
        return read_server_shares(path, visibility);
    }

    let read_dir = fs::read_dir(to_fs_path(path)).map_err(|err| directory_error(path, &err))?;

    let mut entries = Vec::with_capacity(64);

    for entry in read_dir.flatten() {
        let raw_entry_path = entry.path();
        let entry_path = strip_extended_prefix(&raw_entry_path);
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }

        let metadata = entry.metadata().ok();
        if let Some(metadata) = &metadata
            && !metadata_visible(metadata, visibility)
        {
            continue;
        }
        let is_dir = metadata.as_ref().is_some_and(|meta| meta.is_dir())
            || (metadata.is_none()
                && entry
                    .file_type()
                    .map(|file_type| file_type.is_dir())
                    .unwrap_or(false));

        let size = if is_dir {
            0
        } else {
            metadata.as_ref().map_or(0, |meta| meta.len())
        };
        let created = metadata.as_ref().and_then(|meta| meta.created().ok());
        let modified = metadata.as_ref().and_then(|meta| meta.modified().ok());

        entries.push(EntryInfo {
            name_lower: name.to_lowercase(),
            name,
            is_mpeg_ts: !is_dir && crate::integrations::file_is_mpeg_ts(&raw_entry_path),
            path: entry_path,
            is_dir,
            size,
            created,
            modified,
            relative_location: None,
        });
    }

    Ok(entries)
}

fn directory_error(path: &Path, err: &io::Error) -> DirectoryError {
    let auth = err
        .raw_os_error()
        .map(|status| status as u32)
        .filter(|status| network::is_auth_status(*status))
        .and_then(|_| network::auth_request(path));

    DirectoryError {
        message: format_error("No se pudo abrir la carpeta", path, err),
        auth,
    }
}

/// Convierte los recursos compartidos de `\\servidor` en entradas de carpeta.
fn read_server_shares(
    path: &Path,
    visibility: VisibilityOptions,
) -> Result<Vec<EntryInfo>, DirectoryError> {
    let Some(server) = network::unc_server(path) else {
        return Err(DirectoryError {
            message: format!(
                "No se pudo interpretar la ruta de red «{}».",
                path.display()
            ),
            auth: None,
        });
    };

    let shares = network::list_shares(&server).map_err(|failure| DirectoryError {
        message: failure.message,
        auth: failure
            .status
            .filter(|status| network::is_auth_status(*status))
            .and_then(|_| network::auth_request(path)),
    })?;

    let entries = shares
        .into_iter()
        .filter(|share| share_visible(&share.name, visibility))
        .map(|share| {
            let name_lower = share.name.to_lowercase();
            EntryInfo {
                path: PathBuf::from(format!(r"\\{}\{}", server, share.name)),
                name: share.name,
                name_lower,
                is_dir: true,
                size: 0,
                created: None,
                modified: None,
                relative_location: None,
                is_mpeg_ts: false,
            }
        })
        .collect();

    Ok(entries)
}

/// Los recursos administrativos terminados en `$` se ocultan salvo que el
/// usuario haya activado la visualización de elementos ocultos o del sistema.
fn share_visible(name: &str, visibility: VisibilityOptions) -> bool {
    visibility.show_hidden || visibility.show_system || !name.ends_with('$')
}

/// Comprueba los atributos de Windows para decidir si una entrada debe mostrarse.
pub(crate) fn metadata_visible(metadata: &fs::Metadata, visibility: VisibilityOptions) -> bool {
    #[cfg(windows)]
    {
        let attributes = metadata.file_attributes();
        if attributes & FILE_ATTRIBUTE_HIDDEN != 0 && !visibility.show_hidden {
            return false;
        }
        if attributes & FILE_ATTRIBUTE_SYSTEM != 0 && !visibility.show_system {
            return false;
        }
    }

    true
}

fn metadata_attributes(metadata: &fs::Metadata) -> u32 {
    #[cfg(windows)]
    {
        metadata.file_attributes()
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        0
    }
}

/// Construye los datos de una entrada a partir de su ruta. Se usa en segundo
/// plano para los resultados de búsqueda.
pub(crate) fn entry_info_from_metadata(
    path: PathBuf,
    name: String,
    metadata: &fs::Metadata,
) -> EntryInfo {
    let is_dir = metadata.is_dir();
    EntryInfo {
        name_lower: name.to_lowercase(),
        name,
        is_mpeg_ts: !is_dir && crate::integrations::file_is_mpeg_ts(&path),
        path,
        is_dir,
        size: if is_dir { 0 } else { metadata.len() },
        created: metadata.created().ok(),
        modified: metadata.modified().ok(),
        relative_location: None,
    }
}

fn format_error(action: &str, path: &Path, err: &io::Error) -> String {
    format!("{action} «{}»: {}", path.display(), friendly_reason(err))
}

fn friendly_reason(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => "la ruta no existe".to_owned(),
        io::ErrorKind::PermissionDenied => "acceso denegado".to_owned(),
        io::ErrorKind::NotADirectory => "la ruta no es una carpeta".to_owned(),
        io::ErrorKind::AlreadyExists => "ya existe".to_owned(),
        _ => err.to_string(),
    }
}

/// Calcula el SHA-256 de un único archivo en streaming (256 KiB por bloque) sin
/// cargarlo en RAM. Devuelve `Ok(None)` si se cancela antes de terminar.
pub(crate) fn compute_sha256_streaming(
    path: &Path,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    use sha2::{Digest, Sha256};

    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let mut file = fs::File::open(to_fs_path(path))
        .map_err(|err| format!("No se pudo abrir «{}»: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let read = file
            .read(&mut buffer)
            .map_err(|err| format!("No se pudo leer «{}»: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(Some(hex))
}

/// Lanza el cálculo de SHA-256 en un hilo worker cancelable para el modal de Propiedades.
pub fn spawn_compute_sha256(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    request_id: u64,
    path: PathBuf,
    cancel: Arc<AtomicBool>,
) {
    let _ = thread::Builder::new()
        .name("yex-sha256".to_owned())
        .spawn(move || {
            let outcome = compute_sha256_streaming(&path, &cancel);
            match outcome {
                Ok(Some(hash)) => {
                    let _ = tx.send(FsMessage::PropertiesSha256 {
                        request_id,
                        result: Ok(hash),
                    });
                    ctx.request_repaint();
                }
                Ok(None) => {}
                Err(err) => {
                    let _ = tx.send(FsMessage::PropertiesSha256 {
                        request_id,
                        result: Err(err),
                    });
                    ctx.request_repaint();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("reloj del sistema")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("yex_test_{label}_{}_{}", std::process::id(), stamp));
        fs::create_dir_all(&path).expect("crear carpeta temporal");
        path
    }

    #[cfg(windows)]
    fn make_junction(link: &Path, target: &Path) -> bool {
        Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn wait_until_exists(path: &Path) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if fs::symlink_metadata(to_fs_path(path)).is_ok() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn transfer_request(
        op_id: u64,
        sources: Vec<PathBuf>,
        target_dir: PathBuf,
        mode: TransferMode,
    ) -> TransferRequest {
        let pause = Arc::new(AtomicBool::new(false));
        TransferRequest {
            op_id,
            sources,
            target_dir,
            mode,
            cancel: Arc::new(AtomicBool::new(false)),
            pause: pause.clone(),
            telemetry: Arc::new(TransferTelemetry::new(pause)),
            ui_suspended: Arc::new(AtomicBool::new(false)),
            in_flight: Arc::new(AtomicUsize::new(1)),
            batch_failures: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn run_transfer_auto(
        ctx: &egui::Context,
        tx: &Sender<FsMessage>,
        op_id: u64,
        sources: Vec<PathBuf>,
        target_dir: PathBuf,
        mode: TransferMode,
        conflict: ConflictChoice,
    ) -> OperationOutcome {
        run_transfer(
            ctx,
            tx,
            transfer_request(op_id, sources, target_dir, mode),
            Some(conflict),
        )
    }

    #[test]
    fn keep_both_destination_uses_windows_style_numbers() {
        let dir = temp_dir("keep_both");
        fs::write(dir.join("informe.txt"), b"hola").expect("crear archivo");
        fs::create_dir(dir.join("carpeta")).expect("crear carpeta");

        let first = keep_both_destination(&dir.join("informe.txt"), false);
        assert_eq!(first.file_name().unwrap(), "informe (2).txt");
        fs::write(&first, b"copia").expect("crear copia");

        let second = keep_both_destination(&dir.join("informe.txt"), false);
        assert_eq!(second.file_name().unwrap(), "informe (3).txt");

        let folder = keep_both_destination(&dir.join("carpeta"), true);
        assert_eq!(folder.file_name().unwrap(), "carpeta (2)");

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn create_empty_file_creates_and_rejects_existing() {
        let dir = temp_dir("create_file");

        create_empty_file(&dir, "notas.txt").expect("crear archivo");
        let path = dir.join("notas.txt");
        assert!(path.is_file());
        assert_eq!(fs::metadata(&path).expect("metadata").len(), 0);
        assert!(create_empty_file(&dir, "notas.txt").is_err());
        assert!(create_empty_file(&dir, "nombre/inválido.txt").is_err());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn properties_include_folder_size_and_counts() {
        let root = temp_dir("properties");
        fs::write(root.join("a.txt"), vec![1u8; 100]).expect("archivo a");
        fs::create_dir(root.join("subcarpeta")).expect("subcarpeta");
        fs::write(root.join("subcarpeta").join("b.bin"), vec![1u8; 50]).expect("archivo b");

        let cancel = AtomicBool::new(false);
        let data = load_properties(&root, &cancel)
            .expect("no cancelado")
            .expect("propiedades válidas");

        assert!(data.is_dir);
        assert_eq!(data.size, 150);
        assert_eq!(data.files, 2);
        assert_eq!(data.folders, 1);

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn admin_shares_are_hidden_unless_visibility_is_enabled() {
        let hidden = VisibilityOptions::default();
        assert!(share_visible("Shared", hidden));
        assert!(!share_visible("C$", hidden));
        assert!(share_visible(
            "C$",
            VisibilityOptions {
                show_hidden: true,
                show_system: false,
            }
        ));
        assert!(share_visible(
            "C$",
            VisibilityOptions {
                show_hidden: false,
                show_system: true,
            }
        ));
    }

    #[test]
    fn unc_access_errors_request_smb_credentials() {
        let path = Path::new(r"\\servidor\recurso\carpeta");
        let denied = io::Error::from_raw_os_error(5);
        let error = directory_error(path, &denied);
        let auth = error.auth.expect("debe pedir credenciales");
        assert_eq!(auth.server, "servidor");
        assert_eq!(auth.remote, r"\\servidor\recurso");

        let missing = io::Error::from_raw_os_error(53);
        assert!(directory_error(path, &missing).auth.is_none());
    }

    #[test]
    fn resolve_address_target_classifies_real_paths() {
        let root = temp_dir("address_resolution");
        let archive = root.join("paquete.zip");
        let file = root.join("notas.md");
        fs::write(&archive, b"zip").expect("crear zip");
        fs::write(&file, b"notas").expect("crear archivo");

        assert_eq!(
            resolve_address_target(root.clone()),
            AddressResolution::Directory(root.clone())
        );
        assert_eq!(
            resolve_address_target(archive.clone()),
            AddressResolution::VirtualZip(archive)
        );
        assert_eq!(
            resolve_address_target(file.clone()),
            AddressResolution::ExistingFile {
                path: file,
                parent: root.clone(),
                file_name: "notas.md".to_owned(),
            }
        );

        let missing_child = root.join("no_existe.txt");
        assert_eq!(
            resolve_address_target(missing_child.clone()),
            AddressResolution::MissingWithExistingParent {
                requested: missing_child,
                parent: root.clone(),
            }
        );

        let missing_deep = root.join("carpeta_inexistente").join("archivo.txt");
        assert_eq!(
            resolve_address_target(missing_deep.clone()),
            AddressResolution::MissingWithMissingParent {
                requested: missing_deep,
            }
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn invalid_names_are_rejected() {
        assert!(validate_entry_name("").is_err());
        assert!(validate_entry_name("..").is_err());
        assert!(validate_entry_name("a/b").is_err());
        assert!(validate_entry_name("CON").is_ok());
        assert!(validate_entry_name("documento.txt").is_ok());
    }

    #[test]
    fn transfer_copies_directories_and_files() {
        let dir = temp_dir("copy");
        let source = dir.join("origen");
        let destination = dir.join("destino");
        fs::create_dir(&destination).expect("crear destino");
        fs::create_dir_all(source.join("subcarpeta")).expect("crear subcarpeta");
        fs::write(source.join("a.txt"), b"a").expect("crear a.txt");
        fs::write(source.join("subcarpeta").join("b.txt"), b"b").expect("crear b.txt");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let outcome = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![source.clone()],
            destination.clone(),
            TransferMode::Copy,
            ConflictChoice::Replace,
        );
        assert!(outcome.error.is_none());
        assert!(outcome.errors.is_empty());
        assert!(!outcome.cancelled);
        match &outcome.undo {
            Some(UndoAction::CopyBatch { entries }) => {
                assert_eq!(
                    entries,
                    &vec![(Some(source.clone()), destination.join("origen"))]
                );
            }
            other => panic!("undo de copia inesperado: {other:?}"),
        }
        assert_eq!(
            fs::read(destination.join("origen").join("a.txt")).unwrap(),
            b"a"
        );
        assert_eq!(
            fs::read(destination.join("origen").join("subcarpeta").join("b.txt")).unwrap(),
            b"b"
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn conflict_choices_replace_skip_and_keep_both() {
        let dir = temp_dir("transfer_conflicts");
        let source = dir.join("informe.txt");
        fs::write(&source, b"nuevo").expect("crear informe");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();

        let keep_dest = dir.join("keep");
        fs::create_dir(&keep_dest).expect("destino keep");
        fs::write(keep_dest.join("informe.txt"), b"viejo").expect("destino previo");
        let kept = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![source.clone()],
            keep_dest.clone(),
            TransferMode::Copy,
            ConflictChoice::KeepBoth,
        );
        assert!(kept.error.is_none());
        assert!(kept.errors.is_empty());
        assert!(kept.summary.contains("nombre nuevo"));
        assert_eq!(fs::read(keep_dest.join("informe.txt")).unwrap(), b"viejo");
        assert_eq!(
            fs::read(keep_dest.join("informe (2).txt")).unwrap(),
            b"nuevo"
        );

        let replace_dest = dir.join("replace");
        fs::create_dir(&replace_dest).expect("destino replace");
        fs::write(replace_dest.join("informe.txt"), b"viejo").expect("destino previo");
        let replaced = run_transfer_auto(
            &ctx,
            &tx,
            2,
            vec![source.clone()],
            replace_dest.clone(),
            TransferMode::Copy,
            ConflictChoice::Replace,
        );
        assert!(replaced.error.is_none());
        assert!(replaced.errors.is_empty());
        assert_eq!(
            fs::read(replace_dest.join("informe.txt")).unwrap(),
            b"nuevo"
        );

        let skip_dest = dir.join("skip");
        fs::create_dir(&skip_dest).expect("destino skip");
        fs::write(skip_dest.join("informe.txt"), b"viejo").expect("destino previo");
        let skipped = run_transfer_auto(
            &ctx,
            &tx,
            3,
            vec![source],
            skip_dest.clone(),
            TransferMode::Copy,
            ConflictChoice::Skip,
        );
        assert!(skipped.error.is_none());
        assert!(skipped.errors.is_empty());
        assert!(skipped.summary.contains("omitido"));
        assert_eq!(fs::read(skip_dest.join("informe.txt")).unwrap(), b"viejo");

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn interactive_conflicts_wait_for_the_ui_response() {
        let dir = temp_dir("transfer_interactive");
        let source = dir.join("informe.txt");
        let destination = dir.join("destino");
        fs::write(&source, b"nuevo").expect("crear informe");
        fs::create_dir(&destination).expect("crear destino");
        fs::write(destination.join("informe.txt"), b"viejo").expect("destino previo");

        let ctx = egui::Context::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = {
            let ctx = ctx.clone();
            let source = source.clone();
            let destination = destination.clone();
            std::thread::spawn(move || {
                run_transfer(
                    &ctx,
                    &tx,
                    transfer_request(1, vec![source], destination, TransferMode::Copy),
                    None,
                )
            })
        };

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(FsMessage::ConflictRequest { response, .. }) => {
                    response
                        .send(ConflictResponse {
                            choice: ConflictChoice::KeepBoth,
                            apply_to_all: true,
                        })
                        .expect("responder conflicto");
                    break;
                }
                Ok(_) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    assert!(
                        Instant::now() < deadline,
                        "no llegó la petición de conflicto"
                    );
                }
                Err(err) => panic!("canal cerrado: {err}"),
            }
        }

        let outcome = worker.join().expect("hilo de transferencia");
        assert!(outcome.error.is_none());
        assert!(outcome.errors.is_empty());
        assert_eq!(
            fs::read(destination.join("informe (2).txt")).unwrap(),
            b"nuevo"
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn apply_to_all_reuses_the_conflict_decision() {
        let dir = temp_dir("transfer_apply_all");
        let source = dir.join("origen");
        let destination = dir.join("destino");
        fs::create_dir(&source).expect("crear origen");
        fs::create_dir(&destination).expect("crear destino");
        fs::write(source.join("a.txt"), b"nuevo-a").expect("origen a");
        fs::write(source.join("b.txt"), b"nuevo-b").expect("origen b");
        fs::write(destination.join("a.txt"), b"viejo-a").expect("destino a");
        fs::write(destination.join("b.txt"), b"viejo-b").expect("destino b");

        let ctx = egui::Context::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = {
            let ctx = ctx.clone();
            let source = source.clone();
            let destination = destination.clone();
            std::thread::spawn(move || {
                run_transfer(
                    &ctx,
                    &tx,
                    transfer_request(
                        1,
                        vec![source.join("a.txt"), source.join("b.txt")],
                        destination,
                        TransferMode::Copy,
                    ),
                    None,
                )
            })
        };

        let mut conflicts = 0usize;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(FsMessage::ConflictRequest { response, .. }) => {
                    conflicts += 1;
                    response
                        .send(ConflictResponse {
                            choice: ConflictChoice::KeepBoth,
                            apply_to_all: true,
                        })
                        .expect("responder conflicto");
                }
                Ok(_) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    assert!(Instant::now() < deadline, "la transferencia no terminó");
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        let outcome = worker.join().expect("hilo de transferencia");
        assert_eq!(conflicts, 1);
        assert!(outcome.error.is_none());
        assert!(outcome.errors.is_empty());
        assert_eq!(fs::read(destination.join("a (2).txt")).unwrap(), b"nuevo-a");
        assert_eq!(fs::read(destination.join("b (2).txt")).unwrap(), b"nuevo-b");
        assert_eq!(fs::read(destination.join("a.txt")).unwrap(), b"viejo-a");
        assert_eq!(fs::read(destination.join("b.txt")).unwrap(), b"viejo-b");

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn chunked_copy_removes_partial_file_when_cancelled() {
        let dir = temp_dir("chunked_cancel");
        let source = dir.join("grande.bin");
        let destination = dir.join("copia.bin");
        fs::write(&source, vec![7u8; COPY_BUFFER_SIZE * 3]).expect("archivo grande");

        let cancel = AtomicBool::new(false);
        let pause = AtomicBool::new(false);
        let status = copy_file_chunked(&source, &destination, &cancel, &pause, |_| {
            cancel.store(true, Ordering::Relaxed);
        })
        .expect("copiar por bloques");

        assert_eq!(status, CopyStatus::Cancelled);
        assert!(!destination.exists());
        assert!(source.exists());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn chunked_copy_writes_the_whole_file() {
        let dir = temp_dir("chunked_complete");
        let source = dir.join("origen.bin");
        let destination = dir.join("destino.bin");
        let contents = vec![3u8; COPY_BUFFER_SIZE + 12345];
        fs::write(&source, &contents).expect("archivo origen");

        let cancel = AtomicBool::new(false);
        let pause = AtomicBool::new(false);
        let status = copy_file_chunked(&source, &destination, &cancel, &pause, |_| {})
            .expect("copiar por bloques");
        assert_eq!(status, CopyStatus::Completed);
        assert_eq!(fs::read(&destination).unwrap(), contents);

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn transfer_move_skips_same_directory_and_moves_elsewhere() {
        let dir = temp_dir("transfer_move");
        let source = dir.join("mover.txt");
        let destination = dir.join("destino");
        fs::write(&source, b"mover").expect("crear mover");
        fs::create_dir(&destination).expect("crear destino");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();

        let same_dir = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![source.clone()],
            dir.clone(),
            TransferMode::Move,
            ConflictChoice::Replace,
        );
        assert!(same_dir.error.is_none());
        assert!(same_dir.errors.is_empty());
        assert!(same_dir.summary.contains("ya estaba"));
        assert!(source.exists());
        assert!(!dir.join("mover - copia.txt").exists());

        let moved = run_transfer_auto(
            &ctx,
            &tx,
            2,
            vec![source.clone()],
            destination.clone(),
            TransferMode::Move,
            ConflictChoice::Replace,
        );
        assert!(moved.error.is_none());
        assert!(moved.errors.is_empty());
        assert!(!source.exists());
        assert_eq!(fs::read(destination.join("mover.txt")).unwrap(), b"mover");
        match &moved.undo {
            Some(UndoAction::MoveBatch { pairs }) => {
                assert_eq!(pairs, &vec![(source, destination.join("mover.txt"))]);
            }
            other => panic!("undo de movimiento inesperado: {other:?}"),
        }

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn create_rename_and_permanent_delete_operations() {
        let dir = temp_dir("ops");
        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();

        let created = run_create_folder(&dir, "carpeta".to_owned());
        assert!(created.error.is_none());
        let original = dir.join("carpeta");
        assert!(original.is_dir());
        assert!(matches!(
            created.undo,
            Some(UndoAction::CreateBatch { ref entries })
                if entries
                    == &vec![CreateEntry {
                        path: original.clone(),
                        is_dir: true,
                    }]
        ));

        let renamed = run_rename(&original, "carpeta nueva".to_owned());
        assert!(renamed.error.is_none());
        let renamed_path = dir.join("carpeta nueva");
        assert!(renamed_path.is_dir());
        assert!(matches!(
            renamed.undo,
            Some(UndoAction::RenameBatch { ref pairs })
                if pairs == &vec![(original.clone(), renamed_path.clone())]
        ));
        fs::write(renamed_path.join("archivo.txt"), b"x").expect("crear archivo");

        let deleted = run_delete_permanent(&ctx, &tx, 1, vec![renamed_path.clone()]);
        assert!(deleted.error.is_none());
        assert!(deleted.errors.is_empty());
        assert!(!renamed_path.exists());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn copying_a_file_over_itself_is_rejected() {
        let dir = temp_dir("same_copy");
        let source = dir.join("informe.txt");
        fs::write(&source, b"contenido").expect("crear archivo");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let outcome = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![source.clone()],
            dir,
            TransferMode::Copy,
            ConflictChoice::Replace,
        );

        assert!(outcome.error.is_none());
        assert!(!outcome.errors.is_empty());
        assert_eq!(fs::read(&source).unwrap(), b"contenido");

        fs::remove_dir_all(source.parent().unwrap()).ok();
    }

    #[test]
    fn refuses_to_copy_directory_into_itself() {
        let dir = temp_dir("self_copy");
        let source = dir.join("carpeta");
        let child = source.join("sub");
        fs::create_dir_all(&child).expect("crear estructura");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let outcome = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![source],
            child,
            TransferMode::Copy,
            ConflictChoice::Replace,
        );
        assert!(outcome.error.is_none());
        assert!(!outcome.errors.is_empty());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn undo_move_pairs_restores_original_paths() {
        let dir = temp_dir("undo_move");
        let source = dir.join("original.txt");
        let destination = dir.join("movido.txt");
        fs::write(&destination, b"datos").expect("crear destino");

        let (moved, errors, _) =
            undo_move_pairs(vec![(source.clone(), destination.clone())]).expect("deshacer");
        assert_eq!(moved, 1);
        assert!(errors.is_empty());
        assert!(!destination.exists());
        assert_eq!(fs::read(&source).expect("origen restaurado"), b"datos");

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn multi_properties_classifies_types_and_common_parent() {
        assert_eq!(
            classify_multi_kind(&[
                (PathBuf::from(r"C:\a\uno.PNG"), false),
                (PathBuf::from(r"C:\a\dos.png"), false),
            ]),
            MultiKind::CommonExtension("png".to_owned())
        );
        assert_eq!(
            classify_multi_kind(&[
                (PathBuf::from(r"C:\a\uno.png"), false),
                (PathBuf::from(r"C:\a\dos.txt"), false),
            ]),
            MultiKind::Mixed
        );
        assert_eq!(
            classify_multi_kind(&[
                (PathBuf::from(r"C:\a\carpeta1"), true),
                (PathBuf::from(r"C:\a\carpeta2"), true),
            ]),
            MultiKind::FoldersOnly
        );
        assert_eq!(
            classify_multi_kind(&[
                (PathBuf::from(r"C:\a\carpeta1"), true),
                (PathBuf::from(r"C:\a\archivo.txt"), false),
            ]),
            MultiKind::Mixed
        );

        assert_eq!(
            common_parent_dir(&[
                PathBuf::from(r"C:\Users\Demo\a.txt"),
                PathBuf::from(r"c:\users\demo\b.txt"),
            ]),
            Some(PathBuf::from(r"C:\Users\Demo"))
        );
        assert_eq!(
            common_parent_dir(&[
                PathBuf::from(r"C:\Users\A\a.txt"),
                PathBuf::from(r"C:\Users\B\b.txt"),
            ]),
            None
        );

        assert_eq!(round_up_to_cluster(0, 4096), 0);
        assert_eq!(round_up_to_cluster(1, 4096), 4096);
        assert_eq!(round_up_to_cluster(4096, 4096), 4096);
        assert_eq!(round_up_to_cluster(4097, 4096), 8192);
    }

    #[test]
    fn multi_properties_aggregates_files_folders_and_supports_cancellation() {
        let dir = temp_dir("multi_props");
        let file_a = dir.join("a.txt");
        let sub = dir.join("sub");
        let nested = sub.join("nested.bin");
        fs::create_dir_all(&sub).expect("crear subcarpeta");
        fs::write(&file_a, vec![1u8; 100]).expect("escribir a.txt");
        fs::write(&nested, vec![2u8; 5000]).expect("escribir nested.bin");

        let cancel = AtomicBool::new(false);
        let result = aggregate_multi_properties_blocking(&[file_a.clone(), sub.clone()], &cancel)
            .expect("debe calcular propiedades");

        assert_eq!(result.selected_files, 1);
        assert_eq!(result.selected_folders, 1);
        assert_eq!(result.total_files, 2);
        assert_eq!(result.total_folders, 1);
        assert_eq!(result.kind, MultiKind::Mixed);
        assert!(result.common_location.as_deref().is_some_and(|p| same_path(p, &dir)));
        assert_eq!(result.total_size, 5100);
        assert!(result.size_on_disk >= 5100);
        assert!(result.finished);

        let cancelled = AtomicBool::new(true);
        assert!(aggregate_multi_properties_blocking(&[file_a, sub], &cancelled).is_none());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn streaming_sha256_computes_known_digest_and_supports_cancellation() {
        let dir = temp_dir("sha256_stream");
        let file = dir.join("sample.bin");
        fs::write(&file, b"hello world").expect("escribir sample.bin");

        let cancel = AtomicBool::new(false);
        let digest = compute_sha256_streaming(&file, &cancel).expect("calcular sha256");
        assert_eq!(
            digest,
            Some("b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9".to_owned())
        );

        let cancelled = AtomicBool::new(true);
        let aborted = compute_sha256_streaming(&file, &cancelled).expect("cancelado sin error");
        assert_eq!(aborted, None);

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn drag_drop_move_single_and_multi_undo_and_redo() {
        let dir = temp_dir("drag_drop_move");
        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();

        // Un archivo movido a una subcarpeta.
        let single_origin = dir.join("origen_single");
        fs::create_dir_all(&single_origin).expect("origen single");
        let single_src = single_origin.join("uno.txt");
        fs::write(&single_src, b"uno").expect("archivo single");
        let sub_target = dir.join("destino").join("sub");
        fs::create_dir_all(&sub_target).expect("subcarpeta destino");

        let moved_single = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![single_src.clone()],
            sub_target.clone(),
            TransferMode::Move,
            ConflictChoice::KeepBoth,
        );
        assert!(moved_single.error.is_none());
        assert!(moved_single.errors.is_empty());
        let single_dst = sub_target.join("uno.txt");
        assert!(!single_src.exists());
        assert_eq!(fs::read(&single_dst).unwrap(), b"uno");
        let action = moved_single.undo.expect("undo single");
        assert_eq!(
            action,
            UndoAction::MoveBatch {
                pairs: vec![(single_src.clone(), single_dst.clone())],
            }
        );

        let undo = crate::undo::execute_undo_for_test(action);
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(undo.affected_count, 1);
        assert!(single_src.exists());
        assert!(!single_dst.exists());
        assert_eq!(fs::read(&single_src).unwrap(), b"uno");
        assert!(
            undo.focus_paths
                .iter()
                .any(|path| same_path(path, &single_src))
        );

        let redo = crate::undo::execute_redo_for_test(
            undo.next_action.expect("accion para rehacer single"),
        );
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert_eq!(redo.affected_count, 1);
        assert!(!single_src.exists());
        assert_eq!(fs::read(&single_dst).unwrap(), b"uno");

        // Varios archivos movidos a otra carpeta.
        let multi_origin = dir.join("origen_multi");
        fs::create_dir_all(&multi_origin).expect("origen multi");
        let file_a = multi_origin.join("a.txt");
        let file_b = multi_origin.join("b.txt");
        fs::write(&file_a, b"a").expect("archivo a");
        fs::write(&file_b, b"b").expect("archivo b");
        let other_target = dir.join("otra");
        fs::create_dir_all(&other_target).expect("otra carpeta");

        let moved_multi = run_transfer_auto(
            &ctx,
            &tx,
            2,
            vec![file_a.clone(), file_b.clone()],
            other_target.clone(),
            TransferMode::Move,
            ConflictChoice::KeepBoth,
        );
        assert!(moved_multi.error.is_none());
        assert!(moved_multi.errors.is_empty());
        let dest_a = other_target.join("a.txt");
        let dest_b = other_target.join("b.txt");
        assert!(!file_a.exists());
        assert!(!file_b.exists());
        assert_eq!(fs::read(&dest_a).unwrap(), b"a");
        assert_eq!(fs::read(&dest_b).unwrap(), b"b");
        let action = moved_multi.undo.expect("undo multi");
        assert_eq!(
            action,
            UndoAction::MoveBatch {
                pairs: vec![
                    (file_a.clone(), dest_a.clone()),
                    (file_b.clone(), dest_b.clone()),
                ],
            }
        );

        let undo = crate::undo::execute_undo_for_test(action);
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(undo.affected_count, 2);
        assert_eq!(fs::read(&file_a).unwrap(), b"a");
        assert_eq!(fs::read(&file_b).unwrap(), b"b");
        assert!(!dest_a.exists());
        assert!(!dest_b.exists());

        let redo = crate::undo::execute_redo_for_test(
            undo.next_action.expect("accion para rehacer multi"),
        );
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert_eq!(redo.affected_count, 2);
        assert!(!file_a.exists());
        assert!(!file_b.exists());
        assert_eq!(fs::read(&dest_a).unwrap(), b"a");
        assert_eq!(fs::read(&dest_b).unwrap(), b"b");

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn move_with_keep_both_collision_undo_and_redo() {
        let dir = temp_dir("move_keep_both");
        let origin = dir.join("origen");
        let destination = dir.join("destino");
        fs::create_dir_all(&origin).expect("origen");
        fs::create_dir_all(&destination).expect("destino");
        let src = origin.join("archivo.txt");
        let existing = destination.join("archivo.txt");
        fs::write(&src, b"nuevo").expect("archivo origen");
        fs::write(&existing, b"viejo").expect("archivo existente");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let moved = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![src.clone()],
            destination.clone(),
            TransferMode::Move,
            ConflictChoice::KeepBoth,
        );
        assert!(moved.error.is_none());
        assert!(moved.errors.is_empty());
        assert!(!src.exists());
        assert_eq!(fs::read(&existing).unwrap(), b"viejo");
        let kept = destination.join("archivo (2).txt");
        assert_eq!(fs::read(&kept).unwrap(), b"nuevo");

        let action = moved.undo.expect("undo keep both");
        match &action {
            UndoAction::MoveBatch { pairs } => {
                assert_eq!(pairs, &vec![(src.clone(), kept.clone())]);
            }
            other => panic!("undo de movimiento inesperado: {other:?}"),
        }

        let undo = crate::undo::execute_undo_for_test(action);
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(undo.affected_count, 1);
        assert!(src.exists());
        assert_eq!(fs::read(&src).unwrap(), b"nuevo");
        assert_eq!(fs::read(&existing).unwrap(), b"viejo");
        assert!(!kept.exists());

        let redo = crate::undo::execute_redo_for_test(
            undo.next_action.expect("accion para rehacer keep both"),
        );
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert_eq!(redo.affected_count, 1);
        assert!(!src.exists());
        assert_eq!(fs::read(&existing).unwrap(), b"viejo");
        assert_eq!(fs::read(&kept).unwrap(), b"nuevo");

        fs::remove_dir_all(dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn junction_removal_preserves_target_and_cycles_terminate() {
        let dir = temp_dir("junction_safety");
        let target = dir.join("destino_real");
        fs::create_dir_all(target.join("sub")).expect("crear destino real");
        fs::write(target.join("a.txt"), b"contenido-a").expect("escribir a");
        fs::write(target.join("sub").join("b.txt"), b"contenido-b").expect("escribir b");

        let link = dir.join("acceso");
        assert!(make_junction(&link, &target), "no se pudo crear la junction");
        assert!(
            fs::symlink_metadata(&link).is_ok_and(|metadata| is_dir_reparse_point(&metadata)),
            "la junction debe detectarse como punto de reanálisis de carpeta"
        );

        remove_any(&link).expect("eliminar junction");
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(
            fs::read(target.join("a.txt")).expect("leer a"),
            b"contenido-a"
        );
        assert_eq!(
            fs::read(target.join("sub").join("b.txt")).expect("leer b"),
            b"contenido-b"
        );

        let dir_a = dir.join("dir_a");
        let sub = dir_a.join("sub");
        fs::create_dir_all(&sub).expect("crear dir_a");
        fs::write(dir_a.join("real.txt"), b"real").expect("escribir real");
        let loop_link = sub.join("loop");
        assert!(
            make_junction(&loop_link, &dir_a),
            "no se pudo crear la junction de ciclo"
        );

        let (props_tx, props_rx) = mpsc::channel();
        let props_dir = dir_a.clone();
        let props_thread = thread::spawn(move || {
            let _ = props_tx.send(load_properties_blocking(&props_dir));
        });
        let props = props_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("load_properties_blocking no debe colgarse con un ciclo")
            .expect("propiedades válidas");
        props_thread.join().expect("hilo de propiedades");
        assert!(props.is_dir);
        assert_eq!(props.files, 1);
        assert_eq!(props.folders, 1);
        assert_eq!(props.size, 4);

        let (multi_tx, multi_rx) = mpsc::channel();
        let multi_dir = dir_a.clone();
        let multi_thread = thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let _ = multi_tx.send(aggregate_multi_properties_blocking(&[multi_dir], &cancel));
        });
        let multi = multi_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("aggregate_multi_properties_blocking no debe colgarse con un ciclo")
            .expect("propiedades múltiples válidas");
        multi_thread.join().expect("hilo de propiedades múltiples");
        assert!(multi.finished);
        assert_eq!(multi.total_files, 1);
        assert_eq!(multi.total_folders, 2);
        assert_eq!(multi.total_size, 4);

        remove_any(&loop_link).ok();
        fs::remove_dir_all(dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn transfer_copy_skips_directory_junction_without_recursing() {
        let dir = temp_dir("junction_copy");
        let source = dir.join("origen");
        let destination = dir.join("destino");
        let external = dir.join("externo");
        fs::create_dir_all(source.join("sub")).expect("crear origen");
        fs::write(source.join("a.txt"), b"a").expect("escribir a");
        fs::write(source.join("sub").join("b.txt"), b"b").expect("escribir b");
        fs::create_dir_all(&external).expect("crear externo");
        fs::write(external.join("grande.txt"), vec![1u8; 2048]).expect("escribir externo");
        fs::create_dir(&destination).expect("crear destino");

        let link = source.join("node_modules");
        assert!(make_junction(&link, &external), "no se pudo crear la junction");
        assert!(
            fs::symlink_metadata(&link).is_ok_and(|metadata| is_dir_reparse_point(&metadata)),
            "la junction debe detectarse como punto de reanálisis de carpeta"
        );

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let outcome = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![source.clone()],
            destination.clone(),
            TransferMode::Copy,
            ConflictChoice::Replace,
        );
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(!outcome.cancelled);
        assert_eq!(
            fs::read(destination.join("origen").join("a.txt")).expect("leer copia a"),
            b"a"
        );
        assert_eq!(
            fs::read(destination.join("origen").join("sub").join("b.txt"))
                .expect("leer copia b"),
            b"b"
        );
        assert!(fs::symlink_metadata(destination.join("origen").join("node_modules")).is_err());
        assert_eq!(
            fs::read(external.join("grande.txt")).expect("leer externo").len(),
            2048
        );

        remove_any(&link).ok();
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn chunked_copy_cancels_midway_with_four_megabytes() {
        let dir = temp_dir("chunked_cancel_4mb");
        let source = dir.join("grande.bin");
        let destination = dir.join("copia.bin");
        let size = 4 * 1024 * 1024;
        fs::write(&source, vec![9u8; size]).expect("escribir archivo de 4 MB");

        let cancel = AtomicBool::new(false);
        let pause = AtomicBool::new(false);
        let mut chunks = 0usize;
        let status = copy_file_chunked(&source, &destination, &cancel, &pause, |_| {
            chunks += 1;
            if chunks == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .expect("copiar por bloques");

        assert_eq!(status, CopyStatus::Cancelled);
        assert_eq!(chunks, 1);
        assert!(fs::symlink_metadata(to_fs_path(&destination)).is_err());
        assert_eq!(
            fs::metadata(to_fs_path(&source)).expect("origen intacto").len(),
            size as u64
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn transfer_cancellation_removes_partial_file_and_avoids_undo() {
        let dir = temp_dir("transfer_cancel");
        let source_dir = dir.join("origenes");
        let source_file = source_dir.join("grande.bin");
        let size = 4 * 1024 * 1024;
        fs::create_dir_all(&source_dir).expect("crear origen");
        fs::write(&source_file, vec![5u8; size]).expect("escribir archivo grande");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();

        let file_dest_dir = dir.join("destino_archivo");
        fs::create_dir(&file_dest_dir).expect("crear destino archivo");
        let pause = Arc::new(AtomicBool::new(true));
        let cancel = Arc::new(AtomicBool::new(false));
        let request = TransferRequest {
            op_id: 1,
            sources: vec![source_file.clone()],
            target_dir: file_dest_dir.clone(),
            mode: TransferMode::Copy,
            cancel: cancel.clone(),
            pause: pause.clone(),
            telemetry: Arc::new(TransferTelemetry::new(pause.clone())),
            ui_suspended: Arc::new(AtomicBool::new(false)),
            in_flight: Arc::new(AtomicUsize::new(1)),
            batch_failures: Arc::new(AtomicUsize::new(0)),
        };
        let worker = {
            let ctx = ctx.clone();
            let tx = tx.clone();
            thread::spawn(move || run_transfer(&ctx, &tx, request, Some(ConflictChoice::Replace)))
        };
        let expected_file = file_dest_dir.join("grande.bin");
        assert!(
            wait_until_exists(&expected_file),
            "no apareció el archivo parcial de destino"
        );
        cancel.store(true, Ordering::Relaxed);
        let outcome = worker.join().expect("hilo de transferencia");
        assert!(outcome.cancelled);
        assert!(outcome.undo.is_none());
        assert!(fs::symlink_metadata(to_fs_path(&expected_file)).is_err());
        assert!(fs::symlink_metadata(to_fs_path(&source_file)).is_ok());

        let folder_dest_dir = dir.join("destino_carpeta");
        fs::create_dir(&folder_dest_dir).expect("crear destino carpeta");
        let pause = Arc::new(AtomicBool::new(true));
        let cancel = Arc::new(AtomicBool::new(false));
        let request = TransferRequest {
            op_id: 2,
            sources: vec![source_dir.clone()],
            target_dir: folder_dest_dir.clone(),
            mode: TransferMode::Copy,
            cancel: cancel.clone(),
            pause: pause.clone(),
            telemetry: Arc::new(TransferTelemetry::new(pause.clone())),
            ui_suspended: Arc::new(AtomicBool::new(false)),
            in_flight: Arc::new(AtomicUsize::new(1)),
            batch_failures: Arc::new(AtomicUsize::new(0)),
        };
        let worker = {
            let ctx = ctx.clone();
            let tx = tx.clone();
            thread::spawn(move || run_transfer(&ctx, &tx, request, Some(ConflictChoice::Replace)))
        };
        let expected_folder_file = folder_dest_dir.join("origenes").join("grande.bin");
        assert!(
            wait_until_exists(&expected_folder_file),
            "no apareció el archivo parcial dentro de la carpeta"
        );
        cancel.store(true, Ordering::Relaxed);
        let outcome = worker.join().expect("hilo de transferencia de carpeta");
        assert!(outcome.cancelled);
        assert!(outcome.undo.is_none());
        assert!(fs::symlink_metadata(to_fs_path(&expected_folder_file)).is_err());
        assert_eq!(
            fs::metadata(to_fs_path(&source_file))
                .expect("origen intacto")
                .len(),
            size as u64
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn long_paths_support_directory_properties_copy_rename_move_and_undo() {
        let base = temp_dir("long_path");
        let segment = "a".repeat(120);
        let deep_dir = base.join(&segment).join(&segment);
        assert!(
            deep_dir.as_os_str().len() > 270,
            "la ruta de prueba debe superar 270 caracteres"
        );
        fs::create_dir_all(to_fs_path(&deep_dir)).expect("crear ruta larga");
        fs::create_dir_all(to_fs_path(&deep_dir.join("sub"))).expect("crear subcarpeta larga");
        let file = deep_dir.join("archivo.txt");
        let nested = deep_dir.join("sub").join("interno.txt");
        fs::write(to_fs_path(&file), b"contenido-largo").expect("escribir archivo largo");
        fs::write(to_fs_path(&nested), b"interno").expect("escribir interno largo");

        let entries = read_directory_blocking(&deep_dir, VisibilityOptions::default())
            .expect("leer directorio largo");
        assert_eq!(entries.len(), 2);
        for entry in &entries {
            let text = entry.path.to_string_lossy();
            assert!(!text.contains(r"\\?\"), "ruta expuesta con prefijo: {text}");
            assert!(!text.contains(r"\\.\"), "ruta expuesta con prefijo: {text}");
        }
        let file_entry = entries
            .iter()
            .find(|entry| entry.name == "archivo.txt")
            .expect("archivo listado");
        assert_eq!(file_entry.path, file);
        assert_eq!(file_entry.size, 15);

        let props = load_properties_blocking(&deep_dir).expect("propiedades de ruta larga");
        assert!(props.is_dir);
        assert_eq!(props.files, 2);
        assert_eq!(props.folders, 1);
        assert_eq!(props.size, 22);

        let copied = deep_dir.join("copia.txt");
        copy_path_no_overwrite(&file, &copied).expect("copiar archivo de ruta larga");
        assert_eq!(
            fs::read(to_fs_path(&copied)).expect("leer copia"),
            b"contenido-largo"
        );
        let undo_copy = crate::undo::execute_undo_for_test(UndoAction::CopyBatch {
            entries: vec![(Some(file.clone()), copied.clone())],
        });
        assert!(undo_copy.error.is_none(), "{:?}", undo_copy.error);
        assert_eq!(undo_copy.affected_count, 1);
        assert!(fs::symlink_metadata(to_fs_path(&copied)).is_err());
        assert!(fs::symlink_metadata(to_fs_path(&file)).is_ok());

        let renamed = deep_dir.join("renombrado.txt");
        let rename_outcome = run_rename(&file, "renombrado.txt".to_owned());
        assert!(rename_outcome.error.is_none(), "{:?}", rename_outcome.error);
        assert!(fs::symlink_metadata(to_fs_path(&renamed)).is_ok());
        assert!(fs::symlink_metadata(to_fs_path(&file)).is_err());
        let rename_action = rename_outcome.undo.expect("undo de renombrado");
        let undo_rename = crate::undo::execute_undo_for_test(rename_action);
        assert!(undo_rename.error.is_none(), "{:?}", undo_rename.error);
        assert!(fs::symlink_metadata(to_fs_path(&file)).is_ok());
        assert!(fs::symlink_metadata(to_fs_path(&renamed)).is_err());
        let redo_rename = crate::undo::execute_redo_for_test(
            undo_rename.next_action.expect("accion para rehacer renombrado"),
        );
        assert!(redo_rename.error.is_none(), "{:?}", redo_rename.error);
        assert!(fs::symlink_metadata(to_fs_path(&renamed)).is_ok());
        let undo_rename_again = crate::undo::execute_undo_for_test(
            redo_rename.next_action.expect("accion para deshacer de nuevo"),
        );
        assert!(
            undo_rename_again.error.is_none(),
            "{:?}",
            undo_rename_again.error
        );
        assert!(fs::symlink_metadata(to_fs_path(&file)).is_ok());

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let transfer_copy_dir = base.join(&segment).join(format!("{segment}_copia"));
        fs::create_dir_all(to_fs_path(&transfer_copy_dir)).expect("crear destino copia largo");
        let copy_outcome = run_transfer_auto(
            &ctx,
            &tx,
            1,
            vec![file.clone()],
            transfer_copy_dir.clone(),
            TransferMode::Copy,
            ConflictChoice::Replace,
        );
        assert!(copy_outcome.error.is_none(), "{:?}", copy_outcome.error);
        assert!(copy_outcome.errors.is_empty(), "{:?}", copy_outcome.errors);
        let transferred_copy = transfer_copy_dir.join("archivo.txt");
        assert_eq!(
            fs::read(to_fs_path(&transferred_copy)).expect("leer copia transferida"),
            b"contenido-largo"
        );
        let copy_action = copy_outcome.undo.expect("undo de copia transferida");
        let undo_transfer_copy = crate::undo::execute_undo_for_test(copy_action);
        assert!(
            undo_transfer_copy.error.is_none(),
            "{:?}",
            undo_transfer_copy.error
        );
        assert!(fs::symlink_metadata(to_fs_path(&transferred_copy)).is_err());
        assert!(fs::symlink_metadata(to_fs_path(&file)).is_ok());

        let transfer_move_dir = base.join(&segment).join(format!("{segment}_movido"));
        fs::create_dir_all(to_fs_path(&transfer_move_dir)).expect("crear destino mover largo");
        let move_outcome = run_transfer_auto(
            &ctx,
            &tx,
            2,
            vec![file.clone()],
            transfer_move_dir.clone(),
            TransferMode::Move,
            ConflictChoice::Replace,
        );
        assert!(move_outcome.error.is_none(), "{:?}", move_outcome.error);
        assert!(move_outcome.errors.is_empty(), "{:?}", move_outcome.errors);
        let moved = transfer_move_dir.join("archivo.txt");
        assert!(fs::symlink_metadata(to_fs_path(&file)).is_err());
        assert_eq!(
            fs::read(to_fs_path(&moved)).expect("leer movido"),
            b"contenido-largo"
        );
        let move_action = move_outcome.undo.expect("undo de movimiento");
        let undo_move = crate::undo::execute_undo_for_test(move_action);
        assert!(undo_move.error.is_none(), "{:?}", undo_move.error);
        assert!(fs::symlink_metadata(to_fs_path(&file)).is_ok());
        assert!(fs::symlink_metadata(to_fs_path(&moved)).is_err());

        let extended = to_fs_path(&file);
        assert!(extended.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(strip_extended_prefix(&extended), file);
        let normalized = crate::shell::normalize_shell_path(&extended);
        assert!(normalized.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(strip_extended_prefix(&normalized), file);
        let short_extended = Path::new(r"\\?\C:\Users\Demo\corto.txt");
        assert_eq!(
            crate::shell::normalize_shell_path(short_extended),
            PathBuf::from(r"C:\Users\Demo\corto.txt")
        );
        assert_eq!(
            strip_extended_prefix(short_extended),
            PathBuf::from(r"C:\Users\Demo\corto.txt")
        );

        remove_any(&deep_dir).ok();
        remove_any(&transfer_copy_dir).ok();
        remove_any(&transfer_move_dir).ok();
        remove_any(&base.join(&segment)).ok();
        remove_any(&base).ok();
    }

    #[derive(Default)]
    struct MockDriveProvider {
        mask: u32,
        types: HashMap<char, u32>,
        power: HashMap<char, DrivePowerState>,
        labels: HashMap<char, Option<String>>,
        spaces: HashMap<char, Option<(u64, u64)>>,
        delays: HashMap<char, u64>,
        label_calls: HashMap<char, Arc<AtomicUsize>>,
        space_calls: HashMap<char, Arc<AtomicUsize>>,
        power_calls: HashMap<char, Arc<AtomicUsize>>,
    }

    impl MockDriveProvider {
        fn new(mask: u32) -> Self {
            Self {
                mask,
                ..Self::default()
            }
        }

        fn with_drive(
            mut self,
            letter: char,
            drive_type: u32,
            power: DrivePowerState,
            label: &str,
            space: (u64, u64),
        ) -> Self {
            let letter = letter.to_ascii_uppercase();
            self.types.insert(letter, drive_type);
            self.power.insert(letter, power);
            self.labels
                .insert(letter, (!label.is_empty()).then_some(label.to_owned()));
            self.spaces
                .insert(letter, (space.0 > 0 || space.1 > 0).then_some(space));
            self.label_calls.entry(letter).or_default();
            self.space_calls.entry(letter).or_default();
            self.power_calls.entry(letter).or_default();
            self
        }

        fn with_delay(mut self, letter: char, delay_ms: u64) -> Self {
            self.delays.insert(letter.to_ascii_uppercase(), delay_ms);
            self
        }

        fn label_calls(&self, letter: char) -> usize {
            self.label_calls
                .get(&letter.to_ascii_uppercase())
                .map_or(0, |counter| counter.load(Ordering::SeqCst))
        }

        fn space_calls(&self, letter: char) -> usize {
            self.space_calls
                .get(&letter.to_ascii_uppercase())
                .map_or(0, |counter| counter.load(Ordering::SeqCst))
        }

        fn power_calls(&self, letter: char) -> usize {
            self.power_calls
                .get(&letter.to_ascii_uppercase())
                .map_or(0, |counter| counter.load(Ordering::SeqCst))
        }

        fn letter_from_path(path: &Path) -> char {
            network::drive_letter(path).unwrap_or('?')
        }
    }

    impl DriveProbeProvider for MockDriveProvider {
        fn logical_drive_mask(&self) -> u32 {
            self.mask
        }

        fn drive_type(&self, letter: char) -> u32 {
            self.types
                .get(&letter.to_ascii_uppercase())
                .copied()
                .unwrap_or(DRIVE_UNKNOWN)
        }

        fn power_state(&self, letter: char) -> DrivePowerState {
            let letter = letter.to_ascii_uppercase();
            if let Some(counter) = self.power_calls.get(&letter) {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            self.power
                .get(&letter)
                .copied()
                .unwrap_or(DrivePowerState::Unknown)
        }

        fn volume_label(&self, path: &Path) -> Option<String> {
            let letter = Self::letter_from_path(path);
            if let Some(counter) = self.label_calls.get(&letter) {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            if let Some(delay) = self.delays.get(&letter) {
                thread::sleep(Duration::from_millis(*delay));
            }
            self.labels.get(&letter).cloned().flatten()
        }

        fn disk_space(&self, path: &Path) -> Option<(u64, u64)> {
            let letter = Self::letter_from_path(path);
            if let Some(counter) = self.space_calls.get(&letter) {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            if let Some(delay) = self.delays.get(&letter) {
                thread::sleep(Duration::from_millis(*delay));
            }
            self.spaces.get(&letter).copied().flatten()
        }
    }

    fn drive_mask(letters: &[char]) -> u32 {
        letters.iter().fold(0u32, |mask, letter| {
            mask | (1u32 << (*letter as u32 - 'A' as u32))
        })
    }

    fn collect_drive_updates(
        rx: &std::sync::mpsc::Receiver<FsMessage>,
        expected: &[char],
        timeout: Duration,
    ) -> (Vec<char>, HashMap<char, DriveInfo>, Duration) {
        let started = Instant::now();
        let mut initial_letters = Vec::new();
        let mut updates = HashMap::new();
        while expected.iter().any(|letter| !updates.contains_key(letter)) {
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                break;
            }
            let remaining = timeout.saturating_sub(elapsed);
            match rx.recv_timeout(remaining) {
                Ok(FsMessage::DrivesLoaded { drives, .. }) => {
                    initial_letters = drives
                        .iter()
                        .filter_map(|drive| network::drive_letter(&drive.path))
                        .collect();
                }
                Ok(FsMessage::DriveUpdated { drive, .. }) => {
                    if let Some(letter) = network::drive_letter(&drive.path) {
                        updates.insert(letter, drive);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        (initial_letters, updates, started.elapsed())
    }

    #[test]
    fn slow_drive_does_not_block_fast_drives_or_initial_list() {
        let provider = Arc::new(
            MockDriveProvider::new(drive_mask(&['C', 'D', 'E', 'F']))
                .with_drive('C', DRIVE_FIXED, DrivePowerState::On, "System", (100, 40))
                .with_drive('D', DRIVE_FIXED, DrivePowerState::On, "Data", (200, 80))
                .with_drive('E', DRIVE_FIXED, DrivePowerState::On, "Projects", (300, 120))
                .with_drive('F', DRIVE_FIXED, DrivePowerState::On, "Slow", (400, 160))
                .with_delay('F', 2500),
        );
        let (tx, rx) = mpsc::channel();
        spawn_load_drives_with_provider(
            provider,
            7,
            false,
            HashMap::new(),
            move |message| {
                let _ = tx.send(message);
            },
        );

        let (initial_letters, updates, elapsed) =
            collect_drive_updates(&rx, &['C', 'D', 'E'], Duration::from_secs(2));
        assert_eq!(initial_letters, vec!['C', 'D', 'E', 'F']);
        assert!(
            elapsed < Duration::from_millis(100),
            "las unidades rápidas tardaron {elapsed:?}"
        );
        for letter in ['C', 'D', 'E'] {
            let update = updates.get(&letter).expect("actualización rápida");
            assert!(!update.sleeping);
            assert!(!update.label.is_empty());
            assert!(update.total_space > 0);
        }
        assert!(!updates.contains_key(&'F'), "F no debe completarse a tiempo");
    }

    #[test]
    fn sleeping_fixed_drive_is_never_queried_for_volume_or_space_on_startup() {
        let provider = Arc::new(
            MockDriveProvider::new(drive_mask(&['C', 'F', 'Y']))
                .with_drive('C', DRIVE_FIXED, DrivePowerState::On, "System", (100, 40))
                .with_drive(
                    'F',
                    DRIVE_FIXED,
                    DrivePowerState::Sleeping,
                    "Archive",
                    (500, 200),
                )
                .with_drive('Y', DRIVE_REMOTE, DrivePowerState::On, "Remote", (900, 300)),
        );
        let mut cached = HashMap::new();
        cached.insert(
            'F',
            CachedDriveMeta {
                label: "OldArchive".to_owned(),
                total_space: 1000,
                available_space: 400,
            },
        );
        let (tx, rx) = mpsc::channel();
        spawn_load_drives_with_provider(
            Arc::clone(&provider) as Arc<dyn DriveProbeProvider>,
            1,
            false,
            cached,
            move |message| {
                let _ = tx.send(message);
            },
        );

        let (initial_letters, updates, _) =
            collect_drive_updates(&rx, &['C', 'F'], Duration::from_secs(2));
        assert_eq!(initial_letters, vec!['C', 'F', 'Y']);
        let c = updates.get(&'C').expect("C actualizada");
        assert_eq!(c.label, "System");
        assert_eq!(c.total_space, 100);
        assert_eq!(c.available_space, 40);
        assert!(!c.sleeping);
        let f = updates.get(&'F').expect("F actualizada como dormida");
        assert!(f.sleeping);
        assert_eq!(f.label, "OldArchive");
        assert_eq!(f.total_space, 1000);
        assert_eq!(f.available_space, 400);
        assert_eq!(provider.label_calls('F'), 0);
        assert_eq!(provider.space_calls('F'), 0);
        assert_eq!(provider.label_calls('Y'), 0);
        assert_eq!(provider.space_calls('Y'), 0);
        assert_eq!(provider.label_calls('C'), 1);
        assert_eq!(provider.space_calls('C'), 1);
        assert_eq!(provider.power_calls('C'), 1);
        assert_eq!(provider.power_calls('F'), 1);
        assert_eq!(provider.power_calls('Y'), 0);
    }

    #[test]
    fn explicit_refresh_wakes_sleeping_drive_on_demand() {
        let provider = Arc::new(
            MockDriveProvider::new(drive_mask(&['C', 'F', 'Y']))
                .with_drive('C', DRIVE_FIXED, DrivePowerState::On, "System", (100, 40))
                .with_drive(
                    'F',
                    DRIVE_FIXED,
                    DrivePowerState::Sleeping,
                    "Archive",
                    (500, 200),
                )
                .with_drive('Y', DRIVE_REMOTE, DrivePowerState::On, "Remote", (900, 300)),
        );
        let mut cached = HashMap::new();
        cached.insert(
            'F',
            CachedDriveMeta {
                label: "OldArchive".to_owned(),
                total_space: 1000,
                available_space: 400,
            },
        );
        let (tx, rx) = mpsc::channel();
        spawn_load_drives_with_provider(
            Arc::clone(&provider) as Arc<dyn DriveProbeProvider>,
            2,
            true,
            cached,
            move |message| {
                let _ = tx.send(message);
            },
        );

        let (_, updates, _) =
            collect_drive_updates(&rx, &['F', 'Y'], Duration::from_secs(2));
        let f = updates.get(&'F').expect("F despertada bajo demanda");
        assert!(!f.sleeping);
        assert_eq!(f.label, "Archive");
        assert_eq!(f.total_space, 500);
        assert_eq!(f.available_space, 200);
        let y = updates.get(&'Y').expect("Y consultada con force_wake");
        assert!(y.remote);
        assert_eq!(y.label, "Remote");
        assert_eq!(provider.label_calls('F'), 1);
        assert_eq!(provider.space_calls('F'), 1);
        assert_eq!(provider.label_calls('Y'), 1);
        assert_eq!(provider.space_calls('Y'), 1);
        assert_eq!(provider.power_calls('C'), 0);
        assert_eq!(provider.power_calls('F'), 0);
        assert_eq!(provider.power_calls('Y'), 0);
    }
}
