//! Operaciones de sistema de archivos que nunca deben bloquear el hilo de la UI.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use sysinfo::Disks;
use walkdir::WalkDir;

use crate::network::{self, SmbAuthRequest};
use crate::util::same_path;

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetVolumeInformationW(
        root_path_name: *const u16,
        volume_name_buffer: *mut u16,
        volume_name_size: u32,
        volume_serial_number: *mut u32,
        maximum_component_length: *mut u32,
        file_system_flags: *mut u32,
        file_system_name_buffer: *mut u16,
        file_system_name_size: u32,
    ) -> i32;
}

const PROGRESS_INTERVAL: Duration = Duration::from_millis(60);
const MAX_ERRORS: usize = 25;

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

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

/// Error al leer un directorio. Incluye la petición de credenciales SMB cuando
/// Windows devuelve un código de acceso o inicio de sesión.
#[derive(Clone, Debug)]
pub struct DirectoryError {
    pub message: String,
    pub auth: Option<SmbAuthRequest>,
}

/// Eventos que llegan al hilo principal desde los trabajadores.
#[derive(Debug)]
pub enum FsMessage {
    DirectoryLoaded {
        tab_id: u64,
        request_id: u64,
        result: Result<Vec<EntryInfo>, DirectoryError>,
    },
    DrivesLoaded {
        drives: Vec<DriveInfo>,
    },
    WindowsPinsImported {
        result: Result<Vec<PathBuf>, String>,
    },
    PropertiesLoaded {
        request_id: u64,
        result: Result<PropertiesData, String>,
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
        path: PathBuf,
        result: Result<(), String>,
    },
    OperationProgress {
        op_id: u64,
        done: usize,
        total: usize,
    },
    OperationFinished {
        op_id: u64,
        outcome: OperationOutcome,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

/// Resultado de una operación de archivos completa.
#[derive(Debug)]
pub struct OperationOutcome {
    pub summary: String,
    pub error: Option<String>,
    pub errors: Vec<String>,
    pub refresh_dirs: Vec<PathBuf>,
}

impl OperationOutcome {
    fn success(summary: impl Into<String>, refresh_dirs: Vec<PathBuf>) -> Self {
        Self {
            summary: summary.into(),
            error: None,
            errors: Vec::new(),
            refresh_dirs,
        }
    }

    fn failure(message: impl Into<String>, refresh_dirs: Vec<PathBuf>) -> Self {
        Self {
            summary: String::new(),
            error: Some(message.into()),
            errors: Vec::new(),
            refresh_dirs,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferMode {
    Copy,
    Move,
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
        let result = read_directory(&path, visibility);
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
            target: request.target,
            result,
        });
        ctx.request_repaint();
    });
}

/// Enumera las unidades y lee sus etiquetas de volumen en segundo plano.
pub fn spawn_load_drives(ctx: egui::Context, tx: Sender<FsMessage>) {
    thread::spawn(move || {
        let disks = Disks::new_with_refreshed_list().ok();
        let drives = ('A'..='Z')
            .map(|letter| PathBuf::from(format!("{letter}:\\")))
            .filter(|path| path.exists())
            .map(|path| {
                let disk = disks.as_ref().and_then(|disks| {
                    disks
                        .iter()
                        .find(|disk| same_path(disk.mount_point(), &path))
                });
                let label = disk
                    .map(|disk| disk.name().to_string_lossy().trim().to_owned())
                    .filter(|label| !label.is_empty())
                    .or_else(|| volume_label_from_api(&path))
                    .unwrap_or_default();
                DriveInfo {
                    path,
                    label,
                    total_space: disk.map(|disk| disk.total_space()).unwrap_or(0),
                    available_space: disk.map(|disk| disk.available_space()).unwrap_or(0),
                }
            })
            .collect();
        let _ = tx.send(FsMessage::DrivesLoaded { drives });
        ctx.request_repaint();
    });
}

/// Ejecuta una única consulta PowerShell para leer los accesos fijados en Explorer.
pub fn spawn_import_windows_pins(ctx: egui::Context, tx: Sender<FsMessage>) {
    thread::spawn(move || {
        let result = import_windows_pins();
        let _ = tx.send(FsMessage::WindowsPinsImported { result });
        ctx.request_repaint();
    });
}

fn import_windows_pins() -> Result<Vec<PathBuf>, String> {
    let script = concat!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; ",
        "(New-Object -ComObject Shell.Application).Namespace(",
        "'shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}').Items() ",
        "| ForEach-Object { $_.Path }"
    );

    let mut command = Command::new("powershell.exe");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ]);

    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let output = command
        .output()
        .map_err(|err| format!("No se pudo ejecutar PowerShell: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().next().unwrap_or("sin detalles").trim();
        return Err(format!("PowerShell falló: {detail}"));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut seen = HashSet::new();
    let mut paths = Vec::new();

    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let path = PathBuf::from(line);
        if !path.is_dir() {
            continue;
        }
        let key = path.to_string_lossy().to_lowercase();
        if seen.insert(key) {
            paths.push(path);
        }
    }

    Ok(paths)
}

/// Indica si una ruta es la raíz de una unidad o de un recurso de red.
fn is_volume_root(path: &Path) -> bool {
    path.has_root() && path.parent().is_none()
}

fn disk_usage_for(path: &Path) -> Option<DiskUsage> {
    let disks = Disks::new_with_refreshed_list().ok()?;
    let disk = disks
        .iter()
        .find(|disk| same_path(disk.mount_point(), path))?;
    Some(DiskUsage {
        total: disk.total_space(),
        available: disk.available_space(),
    })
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

fn load_properties(path: &Path, cancel: &AtomicBool) -> Option<Result<PropertiesData, String>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let metadata = match fs::metadata(path) {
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
    } else if is_dir && !volume {
        for entry in WalkDir::new(path).follow_links(false) {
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

/// Abre un archivo con la aplicación predeterminada de Windows sin bloquear la UI.
pub fn spawn_open_path(ctx: egui::Context, tx: Sender<FsMessage>, path: PathBuf) {
    thread::spawn(move || {
        let error = open::that(&path).err().map(|err| {
            format!(
                "No se pudo abrir «{}»: {}",
                path.display(),
                friendly_reason(&err)
            )
        });
        let _ = tx.send(FsMessage::OpenFinished { error });
        ctx.request_repaint();
    });
}

/// Copia o mueve una selección a otra carpeta, resolviendo conflictos de nombre.
pub fn spawn_copy_move(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    op_id: u64,
    sources: Vec<PathBuf>,
    target_dir: PathBuf,
    mode: TransferMode,
) {
    thread::spawn(move || {
        let outcome = run_transfer(&ctx, &tx, op_id, sources, target_dir, mode);
        let _ = tx.send(FsMessage::OperationFinished { op_id, outcome });
        ctx.request_repaint();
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
pub fn spawn_create_file(ctx: egui::Context, tx: Sender<FsMessage>, parent: PathBuf, name: String) {
    thread::spawn(move || {
        let path = parent.join(&name);
        let result = create_empty_file(&parent, &name);
        let _ = tx.send(FsMessage::FileCreated { path, result });
        ctx.request_repaint();
    });
}

fn create_empty_file(parent: &Path, name: &str) -> Result<(), String> {
    validate_entry_name(name)?;
    let path = parent.join(name);
    if path.exists() {
        return Err(format!("Ya existe «{}».", path.display()));
    }

    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map(|_| ())
        .map_err(|err| format!("No se pudo crear «{}»: {err}", path.display()))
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
    op_id: u64,
    sources: Vec<PathBuf>,
    target_dir: PathBuf,
    mode: TransferMode,
) -> OperationOutcome {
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

    let target_metadata = match fs::metadata(&target_dir) {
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

    let mut errors = Vec::new();
    let mut source_info = Vec::new();
    let mut total = 0usize;

    for source in &sources {
        match fs::symlink_metadata(source) {
            Ok(metadata) => {
                let items = count_items(source, &metadata);
                total = total.saturating_add(items);
                source_info.push((source.clone(), items, metadata.is_dir()));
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
        };
    }

    let mut progress = Progress::new(ctx, tx, op_id, total);
    let mut successes = 0usize;
    let mut skipped = 0usize;
    let mut renamed = 0usize;

    for (source, items, is_dir) in source_info {
        if mode == TransferMode::Move
            && source
                .parent()
                .is_some_and(|parent| same_path(parent, &target_dir))
        {
            skipped += 1;
            progress.advance(items);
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
            progress.advance(items);
            continue;
        }

        let original_destination = source
            .file_name()
            .map(|name| target_dir.join(name))
            .unwrap_or_else(|| target_dir.clone());

        let destination = match unique_destination(&target_dir, &source, is_dir) {
            Ok(destination) => destination,
            Err(error) => {
                push_error(&mut errors, error);
                progress.advance(items);
                continue;
            }
        };
        if destination != original_destination {
            renamed += 1;
        }

        let errors_before = errors.len();
        let success = match mode {
            TransferMode::Copy => copy_tree(&source, &destination, &mut progress, &mut errors),
            TransferMode::Move => {
                move_tree(&source, &destination, items, &mut progress, &mut errors)
            }
        };

        if success && errors.len() == errors_before {
            successes += 1;
        }
    }

    progress.finish();

    let mut summary = if successes == 0 && !errors.is_empty() {
        "No se completó ninguna operación.".to_owned()
    } else {
        match mode {
            TransferMode::Copy => count_action(successes, "Copiado", "Copiados"),
            TransferMode::Move => count_action(successes, "Movido", "Movidos"),
        }
    };

    if skipped > 0 {
        summary.push_str(&format!(" · {} ya estaba(n) en el destino", skipped));
    }
    if renamed > 0 {
        summary.push_str(&format!(
            " · {renamed} renombrado(s) automáticamente por conflicto"
        ));
    }

    OperationOutcome {
        summary,
        error: None,
        errors,
        refresh_dirs,
    }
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
        match fs::symlink_metadata(&path) {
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
        };
    }

    let _ = tx.send(FsMessage::OperationProgress {
        op_id,
        done: 0,
        total: 0,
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
            }
        }
        Err(err) => OperationOutcome {
            summary: String::new(),
            error: Some(format!("No se pudo enviar a la papelera: {err}")),
            errors,
            refresh_dirs,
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
        match fs::symlink_metadata(&path) {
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
    if destination.exists() && !same_name_ignoring_case {
        return OperationOutcome::failure(
            format!("Ya existe «{}».", destination.display()),
            refresh_dirs,
        );
    }

    match fs::rename(source, &destination) {
        Ok(()) => OperationOutcome::success(format!("Renombrado a «{}».", new_name), refresh_dirs),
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
    if destination.exists() {
        return OperationOutcome::failure(
            format!("Ya existe «{}».", destination.display()),
            refresh_dirs,
        );
    }

    match fs::create_dir(&destination) {
        Ok(()) => OperationOutcome::success(format!("Carpeta «{name}» creada."), refresh_dirs),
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
        });
        self.ctx.request_repaint();
    }
}

fn count_items(path: &Path, metadata: &fs::Metadata) -> usize {
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return 1;
    }

    let mut count: usize = 1;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let child = entry.path();
            if let Ok(child_metadata) = fs::symlink_metadata(&child) {
                count = count.saturating_add(count_items(&child, &child_metadata));
            } else {
                count = count.saturating_add(1);
            }
        }
    }
    count
}

fn copy_tree(
    source: &Path,
    destination: &Path,
    progress: &mut Progress<'_>,
    errors: &mut Vec<String>,
) -> bool {
    let metadata = match fs::symlink_metadata(source) {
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
            return false;
        }
    };

    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        if let Err(err) = fs::create_dir(destination) {
            push_error(
                errors,
                format!(
                    "No se pudo crear «{}»: {}",
                    destination.display(),
                    friendly_reason(&err)
                ),
            );
            return false;
        }
        progress.advance(1);

        let entries = match fs::read_dir(source) {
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
                return false;
            }
        };

        let mut success = true;
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let child_source = entry.path();
                    let child_destination = destination.join(entry.file_name());
                    if !copy_tree(&child_source, &child_destination, progress, errors) {
                        success = false;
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
        success
    } else {
        match fs::copy(source, destination) {
            Ok(_) => {
                progress.advance(1);
                true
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
                false
            }
        }
    }
}

fn move_tree(
    source: &Path,
    destination: &Path,
    items: usize,
    progress: &mut Progress<'_>,
    errors: &mut Vec<String>,
) -> bool {
    if fs::rename(source, destination).is_ok() {
        progress.advance(items);
        return true;
    }

    let errors_before = errors.len();
    if !copy_tree(source, destination, progress, errors) || errors.len() > errors_before {
        return false;
    }

    match remove_any(source) {
        Ok(()) => true,
        Err(err) => {
            push_error(
                errors,
                format!(
                    "Se copió «{}», pero no se pudo eliminar el original: {}",
                    source.display(),
                    friendly_reason(&err)
                ),
            );
            false
        }
    }
}

fn remove_any(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else if metadata.file_type().is_symlink()
        && fs::metadata(path)
            .map(|meta| meta.is_dir())
            .unwrap_or(false)
    {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

fn unique_destination(target_dir: &Path, source: &Path, is_dir: bool) -> Result<PathBuf, String> {
    let Some(source_name) = source.file_name() else {
        return Err(format!(
            "No se pudo determinar el nombre de «{}».",
            source.display()
        ));
    };

    let original = target_dir.join(source_name);
    if !original.exists() {
        return Ok(original);
    }

    let (stem, extension) = if is_dir {
        (source_name.to_string_lossy().into_owned(), None)
    } else {
        (
            source
                .file_stem()
                .unwrap_or(source_name)
                .to_string_lossy()
                .into_owned(),
            source
                .extension()
                .map(|extension| extension.to_string_lossy().into_owned()),
        )
    };

    for counter in 1..=10_000 {
        let suffix = if counter == 1 {
            " - copia".to_owned()
        } else {
            format!(" - copia ({counter})")
        };
        let candidate_name = match &extension {
            Some(extension) => format!("{stem}{suffix}.{extension}"),
            None => format!("{stem}{suffix}"),
        };
        let candidate = target_dir.join(candidate_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(format!(
        "No se encontró un nombre libre para «{}».",
        source_name.to_string_lossy()
    ))
}

fn target_is_inside_source(target_dir: &Path, source: &Path) -> bool {
    let source = fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    let target = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    target.starts_with(&source)
}

#[cfg(windows)]
fn volume_label_from_api(path: &Path) -> Option<String> {
    let mut root: Vec<u16> = path.as_os_str().encode_wide().collect();
    if root.last() != Some(&(b'\\' as u16)) {
        root.push(b'\\' as u16);
    }
    root.push(0);

    let mut name = [0u16; 261];
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            name.as_mut_ptr(),
            name.len() as u32,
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

    let read_dir = fs::read_dir(path).map_err(|err| directory_error(path, &err))?;

    let mut entries = Vec::new();

    for entry in read_dir.flatten() {
        let entry_path = entry.path();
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
pub fn path_visible(path: &Path, visibility: VisibilityOptions) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => metadata_visible(&metadata, visibility),
        Err(_) => true,
    }
}

fn metadata_visible(metadata: &fs::Metadata, visibility: VisibilityOptions) -> bool {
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
pub fn make_entry_info(path: PathBuf) -> io::Result<EntryInfo> {
    let metadata = fs::metadata(&path)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();

    Ok(EntryInfo {
        name_lower: name.to_lowercase(),
        name,
        path,
        is_dir: metadata.is_dir(),
        size: if metadata.is_dir() { 0 } else { metadata.len() },
        created: metadata.created().ok(),
        modified: metadata.modified().ok(),
        relative_location: None,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("reloj del sistema")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "hexplorer_test_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&path).expect("crear carpeta temporal");
        path
    }

    #[test]
    fn unique_destination_keeps_extension() {
        let dir = temp_dir("unique");
        fs::write(dir.join("informe.txt"), b"hola").expect("crear archivo");

        let first =
            unique_destination(&dir, &dir.join("informe.txt"), false).expect("primer nombre libre");
        assert_eq!(first.file_name().unwrap(), "informe - copia.txt");

        fs::write(&first, b"copia").expect("crear copia");
        let second = unique_destination(&dir, &dir.join("informe.txt"), false)
            .expect("segundo nombre libre");
        assert_eq!(second.file_name().unwrap(), "informe - copia (2).txt");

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
    fn invalid_names_are_rejected() {
        assert!(validate_entry_name("").is_err());
        assert!(validate_entry_name("..").is_err());
        assert!(validate_entry_name("a/b").is_err());
        assert!(validate_entry_name("CON").is_ok());
        assert!(validate_entry_name("documento.txt").is_ok());
    }

    #[test]
    fn copy_tree_copies_directories_and_files() {
        let dir = temp_dir("copy");
        let source = dir.join("origen");
        let destination = dir.join("destino");
        fs::create_dir_all(source.join("subcarpeta")).expect("crear subcarpeta");
        fs::write(source.join("a.txt"), b"a").expect("crear a.txt");
        fs::write(source.join("subcarpeta").join("b.txt"), b"b").expect("crear b.txt");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut progress = Progress::new(
            &ctx,
            &tx,
            1,
            count_items(&source, &fs::symlink_metadata(&source).unwrap()),
        );
        let mut errors = Vec::new();
        assert!(copy_tree(&source, &destination, &mut progress, &mut errors));
        assert!(errors.is_empty());
        assert_eq!(fs::read(destination.join("a.txt")).unwrap(), b"a");
        assert_eq!(
            fs::read(destination.join("subcarpeta").join("b.txt")).unwrap(),
            b"b"
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn transfer_copy_renames_conflicts() {
        let dir = temp_dir("transfer_copy");
        let source = dir.join("informe.txt");
        fs::write(&source, b"contenido").expect("crear informe");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let first = run_transfer(
            &ctx,
            &tx,
            1,
            vec![source.clone()],
            dir.clone(),
            TransferMode::Copy,
        );
        assert!(first.error.is_none());
        assert!(first.errors.is_empty());
        assert!(first.summary.contains("renombrado"));

        let copy = dir.join("informe - copia.txt");
        assert_eq!(fs::read(&copy).unwrap(), b"contenido");
        assert_eq!(fs::read(&source).unwrap(), b"contenido");

        let second = run_transfer(&ctx, &tx, 2, vec![source], dir.clone(), TransferMode::Copy);
        assert!(second.error.is_none());
        assert!(dir.join("informe - copia (2).txt").exists());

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

        let same_dir = run_transfer(
            &ctx,
            &tx,
            1,
            vec![source.clone()],
            dir.clone(),
            TransferMode::Move,
        );
        assert!(same_dir.error.is_none());
        assert!(same_dir.errors.is_empty());
        assert!(same_dir.summary.contains("ya estaba"));
        assert!(source.exists());
        assert!(!dir.join("mover - copia.txt").exists());

        let moved = run_transfer(
            &ctx,
            &tx,
            2,
            vec![source.clone()],
            destination.clone(),
            TransferMode::Move,
        );
        assert!(moved.error.is_none());
        assert!(moved.errors.is_empty());
        assert!(!source.exists());
        assert_eq!(fs::read(destination.join("mover.txt")).unwrap(), b"mover");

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

        let renamed = run_rename(&original, "carpeta nueva".to_owned());
        assert!(renamed.error.is_none());
        let renamed_path = dir.join("carpeta nueva");
        assert!(renamed_path.is_dir());
        fs::write(renamed_path.join("archivo.txt"), b"x").expect("crear archivo");

        let deleted = run_delete_permanent(&ctx, &tx, 1, vec![renamed_path.clone()]);
        assert!(deleted.error.is_none());
        assert!(deleted.errors.is_empty());
        assert!(!renamed_path.exists());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn refuses_to_copy_directory_into_itself() {
        let dir = temp_dir("self_copy");
        let source = dir.join("carpeta");
        let child = source.join("sub");
        fs::create_dir_all(&child).expect("crear estructura");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let outcome = run_transfer(&ctx, &tx, 1, vec![source], child, TransferMode::Copy);
        assert!(outcome.error.is_none());
        assert!(!outcome.errors.is_empty());

        fs::remove_dir_all(dir).ok();
    }
}
