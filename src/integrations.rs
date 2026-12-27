//! Integraciones con programas instalados en Windows.
//!
//! La detección, el lanzamiento de procesos y los análisis de Defender se
//! ejecutan siempre fuera del hilo de la UI.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::thread;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use eframe::egui;

use crate::config::{
    CustomIntegration, CustomIntegrationKind, CustomTarget, IntegrationEntry, IntegrationsConfig,
};
use crate::fs_ops;
use crate::shell;
use crate::util::{path_is_within, same_path};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilePickerTarget {
    SevenZip,
    NotepadPlusPlus,
    Vlc,
    WindowsDefender,
    VsCode,
    CustomIndex(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoogleDriveAction {
    OpenInDrive,
    CopyLink,
}

#[derive(Clone, Debug, Default)]
pub struct DetectedIntegrations {
    pub seven_zip: Option<PathBuf>,
    pub notepad_plus_plus: Option<PathBuf>,
    pub vlc: Option<PathBuf>,
    pub windows_defender: Option<PathBuf>,
    pub vscode: Option<PathBuf>,
    pub windows_terminal: Option<PathBuf>,
    pub google_drive_roots: Vec<PathBuf>,
}

#[derive(Debug)]
pub enum IntegrationMessage {
    Detected {
        detected: DetectedIntegrations,
    },
    Available {
        available: AvailableIntegrations,
    },
    FilePicked {
        target: FilePickerTarget,
        path: PathBuf,
    },
    Notice {
        text: String,
        is_error: bool,
    },
    DefenderFinished {
        paths: Vec<PathBuf>,
        result: Result<String, String>,
    },
}

/// Rutas disponibles después de aplicar la configuración y comprobar que los
/// ejecutables siguen existiendo.
#[derive(Clone, Debug, Default)]
pub struct AvailableIntegrations {
    pub seven_zip_fm: Option<PathBuf>,
    pub seven_zip_g: Option<PathBuf>,
    pub notepad_plus_plus: Option<PathBuf>,
    pub notepad_fallback: Option<PathBuf>,
    pub vlc: Option<PathBuf>,
    pub windows_defender: Option<PathBuf>,
    pub vscode: Option<PathBuf>,
    pub terminal: bool,
    pub use_windows_terminal: bool,
    pub windows_terminal: Option<PathBuf>,
    pub google_drive_roots: Vec<PathBuf>,
    pub custom: Vec<CustomIntegration>,
}

impl AvailableIntegrations {
    #[cfg(test)]
    pub fn from_config(config: &IntegrationsConfig) -> Self {
        Self::from_config_with_cached(config, &[], None, Vec::new())
    }

    pub fn from_config_with_cached(
        config: &IntegrationsConfig,
        custom_integrations: &[CustomIntegration],
        cached_wt: Option<PathBuf>,
        cached_gdrive_roots: Vec<PathBuf>,
    ) -> Self {
        let (seven_zip_fm, seven_zip_g) = seven_zip_pair(&config.seven_zip);
        let notepad_plus_plus = active_path(&config.notepad_plus_plus);
        let notepad_fallback = find_windows_notepad();

        let custom = custom_integrations
            .iter()
            .filter(|entry| {
                entry.enabled
                    && !entry.name.trim().is_empty()
                    && !entry.command.trim().is_empty()
            })
            .cloned()
            .collect();

        Self {
            seven_zip_fm,
            seven_zip_g,
            notepad_plus_plus,
            notepad_fallback,
            vlc: active_path(&config.vlc),
            windows_defender: active_path(&config.windows_defender),
            vscode: active_path(&config.vscode),
            terminal: config.terminal,
            use_windows_terminal: config.use_windows_terminal,
            windows_terminal: cached_wt,
            google_drive_roots: cached_gdrive_roots,
            custom,
        }
    }

    pub fn seven_zip_available(&self) -> bool {
        self.seven_zip_fm.is_some() || self.seven_zip_g.is_some()
    }

    /// Devuelve Notepad++ si está disponible, o el Bloc de notas de Windows (`notepad.exe`) como respaldo.
    pub fn effective_notepad(&self) -> Option<&Path> {
        self.notepad_plus_plus
            .as_deref()
            .or(self.notepad_fallback.as_deref())
    }

    pub fn effective_windows_terminal(&self) -> Option<&Path> {
        if self.use_windows_terminal {
            self.windows_terminal.as_deref()
        } else {
            None
        }
    }

    pub fn is_in_google_drive(&self, path: &Path) -> bool {
        is_google_drive_path(path, &self.google_drive_roots)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalShell {
    Cmd,
    PowerShell,
    CmdAdmin,
    PowerShellAdmin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntegrationAction {
    SevenZipOpen {
        exe: PathBuf,
        archive: PathBuf,
    },
    SevenZipExtract {
        exe: PathBuf,
        jobs: Vec<(PathBuf, PathBuf)>,
    },
    SevenZipAdd {
        exe: PathBuf,
        archive: PathBuf,
        source: PathBuf,
    },
    SevenZipAddWizard {
        exe: PathBuf,
        sources: Vec<PathBuf>,
    },
    NotepadPlusPlus {
        exe: PathBuf,
        file: PathBuf,
    },
    VlcPlay {
        exe: PathBuf,
        target: PathBuf,
    },
    VlcEnqueue {
        exe: PathBuf,
        target: PathBuf,
    },
    VsCode {
        exe: PathBuf,
        target: PathBuf,
    },
    Terminal {
        shell: TerminalShell,
        dir: PathBuf,
        wt_exe: Option<PathBuf>,
    },
    DefenderScan {
        exe: PathBuf,
        paths: Vec<PathBuf>,
    },
    GoogleDrive {
        path: PathBuf,
        action: GoogleDriveAction,
    },
    Custom {
        kind: CustomIntegrationKind,
        command: String,
        args: Vec<String>,
        dir: PathBuf,
        wt_exe: Option<PathBuf>,
    },
}

pub fn is_archive(path: &Path) -> bool {
    extension_matches(path, &["zip", "7z", "rar", "tar", "gz", "bz2", "xz", "iso"])
}

pub fn is_media(path: &Path, is_mpeg_ts: bool) -> bool {
    if extension_matches(path, &["ts"]) {
        return is_mpeg_ts;
    }
    extension_matches(
        path,
        &[
            "mp4", "mkv", "avi", "mov", "webm", "wmv", "flv", "m4v", "ts", "m2ts",
            "mp3", "flac", "wav", "ogg", "aac", "m4a", "opus", "wma", "m3u", "m3u8", "pls",
        ],
    )
}

/// TypeScript and MPEG transport streams share the .ts suffix.
pub(crate) fn file_is_mpeg_ts(path: &Path) -> bool {
    use std::io::Read as _;

    if !extension_matches(path, &["ts"]) {
        return false;
    }
    let mut prefix = [0; 412];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut prefix))
        .is_ok()
        && [(0, 188), (4, 192), (0, 204)].into_iter().any(|(start, packet)| {
            (0..3).all(|index| {
                let header = start + packet * index;
                prefix[header] == 0x47 && prefix[header + 3] & 0x30 != 0
            })
        })
}

pub fn notepad_editable(path: &Path) -> bool {
    !is_media(path, false) && !is_archive(path) && !extension_matches(path, &[
        "exe", "dll", "msi", "sys", "com", "obj", "lib", "so", "dylib", "bin", "lnk",
        "png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "tif", "tiff", "avif", "heic",
        "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "epub",
        "cab", "xz", "zst", "tgz", "jar", "woff", "woff2", "ttf", "otf",
    ])
}

pub fn vscode_editable(path: &Path) -> bool {
    extension_matches(path, &[
        "txt", "md", "markdown", "rst", "org", "adoc", "log", "csv", "tsv",
        "json", "jsonc", "yaml", "yml", "toml", "xml", "html", "htm", "css", "scss", "sass",
        "less", "ini", "cfg", "conf", "config", "properties", "env", "editorconfig", "gitignore",
        "gitattributes", "rs", "c", "h", "cc", "cpp", "cxx", "hpp", "cs", "fs", "vb",
        "py", "pyw", "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "vue", "svelte",
        "go", "java", "kt", "kts", "scala", "swift", "m", "mm", "rb", "php", "pl", "lua",
        "ps1", "psm1", "psd1", "bat", "cmd", "sh", "bash", "zsh", "fish", "sql", "graphql",
        "proto", "tf", "tex", "cmake", "gradle", "lock", "sln", "csproj", "make",
    ]) || path.file_name().is_some_and(|name| [
        "Dockerfile", "Containerfile", "Makefile", "Justfile", "README", "LICENSE", "CHANGELOG",
        ".env", ".editorconfig", ".gitignore", ".gitattributes", ".npmrc", ".prettierrc",
    ].iter().any(|known| name.eq_ignore_ascii_case(known)))
}

pub fn archive_stem(path: &Path) -> String {
    path.file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "archivo".to_owned())
}

pub fn archive_name(path: &Path) -> String {
    let name = if path.is_dir() {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    } else {
        path.file_stem()
            .map(|name| name.to_string_lossy().into_owned())
    }
    .filter(|name| !name.is_empty())
    .unwrap_or_else(|| "archivo".to_owned());

    format!("{name}.7z")
}

/// Lanza la detección en segundo plano. Se consulta al arrancar y también desde
/// el botón «Detectar programas».
pub fn spawn_detect_integrations(
    ctx: egui::Context,
    tx: Sender<IntegrationMessage>,
    force_wake: bool,
) {
    thread::spawn(move || {
        let detected = detect_integrations(force_wake);
        let _ = tx.send(IntegrationMessage::Detected { detected });
        ctx.request_repaint();
    });
}

/// Resuelve en segundo plano qué integraciones configuradas existen realmente,
/// preservando las rutas ya detectadas sin reescanear.
pub fn spawn_refresh_available(
    ctx: egui::Context,
    tx: Sender<IntegrationMessage>,
    config: IntegrationsConfig,
    custom_integrations: Vec<CustomIntegration>,
    cached_wt: Option<PathBuf>,
    cached_gdrive_roots: Vec<PathBuf>,
) {
    thread::spawn(move || {
        let available = AvailableIntegrations::from_config_with_cached(
            &config,
            &custom_integrations,
            cached_wt,
            cached_gdrive_roots,
        );
        let _ = tx.send(IntegrationMessage::Available { available });
        ctx.request_repaint();
    });
}

/// Abre el selector nativo de archivos de Windows en un hilo worker sin bloquear la UI.
pub fn spawn_pick_executable(
    ctx: egui::Context,
    tx: Sender<IntegrationMessage>,
    target: FilePickerTarget,
    title: String,
) {
    let _ = thread::Builder::new()
        .name("yex-file-picker".to_owned())
        .spawn(move || {
            if let Some(path) = shell::pick_executable_file(&title) {
                let _ = tx.send(IntegrationMessage::FilePicked { target, path });
                ctx.request_repaint();
            }
        });
}

/// Codifica un parámetro de URI según RFC 3986 (solo caracteres no reservados sin escapar).
pub fn percent_encode_uri_component(input: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(input.len() + 16);
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn detect_integrations(force_wake: bool) -> DetectedIntegrations {
    let _span =
        crate::app::StartupSpan::start("detect_integrations", "integrations::detect");
    let roots = standard_roots();

    DetectedIntegrations {
        seven_zip: find_standard(&roots, &[r"7-Zip\7zFM.exe", r"7-Zip\7zG.exe"])
            .or_else(|| find_in_path(&["7zFM.exe", "7zG.exe"])),
        notepad_plus_plus: find_standard(&roots, &[r"Notepad++\notepad++.exe"])
            .or_else(|| find_in_path(&["notepad++.exe"])),
        vlc: find_standard(&roots, &[r"VideoLAN\VLC\vlc.exe"])
            .or_else(|| find_in_path(&["vlc.exe"])),
        windows_defender: find_standard(&roots, &[r"Windows Defender\MpCmdRun.exe"])
            .or_else(find_defender_platform),
        vscode: find_standard(
            &roots,
            &[
                r"Microsoft VS Code\Code.exe",
                r"Programs\Microsoft VS Code\Code.exe",
                r"Microsoft VS Code\bin\code.cmd",
            ],
        )
        .or_else(|| find_in_path(&["Code.exe", "code.cmd"])),
        windows_terminal: find_standard(&roots, &[r"Microsoft\WindowsApps\wt.exe"])
            .or_else(|| find_in_path(&["wt.exe"])),
        google_drive_roots: detect_google_drive_roots(force_wake),
    }
}

fn find_windows_notepad() -> Option<PathBuf> {
    if let Some(windir) = env::var_os("SystemRoot").or_else(|| env::var_os("WINDIR")) {
        let candidate = PathBuf::from(windir).join("System32").join("notepad.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    find_in_path(&["notepad.exe"])
}

fn normalize_mount_point(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let normalized = match bytes {
        [letter] if letter.is_ascii_alphabetic() => {
            format!("{}:\\", char::from(letter.to_ascii_uppercase()))
        }
        [letter, b':'] if letter.is_ascii_alphabetic() => {
            format!("{}:\\", char::from(letter.to_ascii_uppercase()))
        }
        _ => trimmed.replace('/', "\\"),
    };
    let path = shell::normalize_shell_path(Path::new(&normalized));
    (!path.as_os_str().is_empty()).then_some(path)
}

fn collect_mount_point_paths(value: &serde_json::Value, out: &mut Vec<PathBuf>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if key.eq_ignore_ascii_case("mount_point_path") {
                    if let Some(raw) = child.as_str()
                        && let Some(path) = normalize_mount_point(raw)
                    {
                        out.push(path);
                    }
                } else {
                    collect_mount_point_paths(child, out);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_mount_point_paths(item, out);
            }
        }
        serde_json::Value::String(text)
            if text.trim_start().starts_with(['{', '[']) =>
        {
            if let Ok(nested) = serde_json::from_str::<serde_json::Value>(text) {
                collect_mount_point_paths(&nested, out);
            }
        }
        _ => {}
    }
}

fn scan_mount_point_path_fallback(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(index) = lower[cursor..].find("mount_point_path") {
        let after_key = cursor + index + "mount_point_path".len();
        if let Some(colon) = text[after_key..].find(':') {
            let after_colon = after_key + colon + 1;
            if let Some(open_quote) = text[after_colon..].find('"') {
                let value_start = after_colon + open_quote + 1;
                if let Some(close_quote) = text[value_start..].find('"') {
                    let raw = &text[value_start..value_start + close_quote];
                    if let Some(path) = normalize_mount_point(raw) {
                        out.push(path);
                    }
                    cursor = value_start + close_quote + 1;
                    continue;
                }
            }
        }
        cursor = after_key;
    }
    out
}

fn extract_mount_points_from_preferences(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        collect_mount_point_paths(&value, &mut out);
    }
    if out.is_empty() {
        out.extend(scan_mount_point_path_fallback(text));
    }
    out
}

#[cfg(windows)]
fn read_google_drive_registry_roots() -> Vec<PathBuf> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };

    struct HkeyGuard(HKEY);

    impl Drop for HkeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` es un HKEY abierto propiedad exclusiva de `HkeyGuard`.
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    fn query_string(hkey: HKEY, name: &str) -> Option<String> {
        let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut value_type = 0u32;
        let mut byte_len = 0u32;
        // SAFETY: `wide_name` es UTF-16 terminado en nulo y los punteros de salida son válidos.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                wide_name.as_ptr(),
                std::ptr::null_mut(),
                &mut value_type,
                std::ptr::null_mut(),
                &mut byte_len,
            )
        };
        if status != ERROR_SUCCESS
            || !matches!(value_type, REG_SZ | REG_EXPAND_SZ)
            || byte_len == 0
            || byte_len > 64 * 1024
        {
            return None;
        }
        let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
        let mut actual_len = u32::try_from(buf.len() * 2).unwrap_or(0);
        // SAFETY: `buf` tiene capacidad `actual_len` bytes para la cadena UTF-16.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                wide_name.as_ptr(),
                std::ptr::null_mut(),
                &mut value_type,
                buf.as_mut_ptr().cast::<u8>(),
                &mut actual_len,
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let units = (actual_len as usize / 2).min(buf.len());
        let end = buf[..units].iter().position(|&ch| ch == 0).unwrap_or(units);
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    let subkey: Vec<u16> = r"Software\Google\DriveFS"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: `subkey` es UTF-16 terminado en nulo y `hkey` es un puntero de salida válido.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS || hkey.is_null() {
        return Vec::new();
    }
    let _guard = HkeyGuard(hkey);

    let mut roots = Vec::new();
    if let Some(value) = query_string(hkey, "DefaultMountPoint")
        && let Some(path) = normalize_mount_point(&value)
    {
        roots.push(path);
    }
    if let Some(value) = query_string(hkey, "PerAccountPreferences") {
        roots.extend(extract_mount_points_from_preferences(&value));
    }
    roots
}

#[cfg(not(windows))]
fn read_google_drive_registry_roots() -> Vec<PathBuf> {
    Vec::new()
}

fn registry_root_available(
    root: &Path,
    provider: &dyn fs_ops::DriveProbeProvider,
    mask: u32,
) -> bool {
    let Some(letter) = crate::network::drive_letter(root) else {
        return false;
    };
    let letter = letter.to_ascii_uppercase();
    let offset = u32::from(letter).saturating_sub(u32::from('A'));
    if offset >= 26 {
        return false;
    }
    let bit = 1u32 << offset;
    if mask & bit == 0 {
        return false;
    }
    let drive_type = provider.drive_type(letter);
    !matches!(drive_type, fs_ops::DRIVE_UNKNOWN | fs_ops::DRIVE_NO_ROOT_DIR)
}

pub(crate) fn detect_google_drive_roots_with(
    provider: &dyn fs_ops::DriveProbeProvider,
    force_wake: bool,
    registry_roots: Vec<PathBuf>,
    home_dir: Option<PathBuf>,
) -> Vec<PathBuf> {
    let _span = crate::app::StartupSpan::start(
        "detect_google_drive_roots",
        "integrations::google_drive",
    );
    let mut roots: Vec<PathBuf> = Vec::new();
    let mask = provider.logical_drive_mask();

    for raw_root in registry_roots {
        let Some(root) = normalize_mount_point(&raw_root.to_string_lossy()) else {
            continue;
        };
        if !registry_root_available(&root, provider, mask) {
            continue;
        }
        if !roots.iter().any(|existing| same_path(existing, &root)) {
            roots.push(root);
        }
    }

    for letter_byte in b'C'..=b'Z' {
        let bit = 1u32 << u32::from(letter_byte - b'A');
        if mask & bit == 0 {
            continue;
        }
        let letter = char::from(letter_byte);
        let drive_type = provider.drive_type(letter);
        if matches!(
            drive_type,
            fs_ops::DRIVE_UNKNOWN
                | fs_ops::DRIVE_NO_ROOT_DIR
                | fs_ops::DRIVE_REMOTE
                | fs_ops::DRIVE_CDROM
        ) {
            continue;
        }
        if drive_type == fs_ops::DRIVE_FIXED
            && !force_wake
            && provider.power_state(letter) == fs_ops::DrivePowerState::Sleeping
        {
            continue;
        }
        let root = PathBuf::from(format!("{letter}:\\"));
        if roots.iter().any(|existing| same_path(existing, &root)) {
            continue;
        }
        let label_span = crate::app::StartupSpan::start_with(
            "google_drive_volume_label",
            || format!("{letter}:\\"),
        );
        let label = provider.volume_label(&root);
        drop(label_span);
        if label.is_some_and(|label| label.to_ascii_lowercase().contains("google drive")) {
            roots.push(root);
        }
    }

    if let Some(home) = home_dir {
        let mirror = home.join("Google Drive");
        if !fs_ops::is_path_on_sleeping_or_remote_drive(&mirror)
            && mirror.is_dir()
            && !roots.iter().any(|existing| same_path(existing, &mirror))
        {
            roots.push(mirror);
        }
    }
    roots
}

fn detect_google_drive_roots(force_wake: bool) -> Vec<PathBuf> {
    let provider = fs_ops::Win32DriveProbeProvider;
    let registry_roots = read_google_drive_registry_roots();
    let home_dir = shell::known_home_dir();
    detect_google_drive_roots_with(&provider, force_wake, registry_roots, home_dir)
}

pub fn is_google_drive_path(path: &Path, roots: &[PathBuf]) -> bool {
    let clean = clean_vscode_target_path(path);
    roots.iter().any(|root| path_is_within(&clean, root))
}

#[derive(Clone, Debug)]
pub struct CustomTargetContext<'a> {
    pub path: &'a Path,
    pub is_dir: bool,
    pub is_background: bool,
    pub is_multiple: bool,
}

/// Comprueba si una integración declarativa `[[custom_integrations]]` aplica al objetivo actual.
pub fn custom_integration_matches(
    custom: &CustomIntegration,
    ctx: &CustomTargetContext<'_>,
) -> bool {
    if !custom.enabled || custom.name.trim().is_empty() || custom.command.trim().is_empty() {
        return false;
    }
    if ctx.is_multiple && !custom.allow_multiple {
        return false;
    }

    let target_ok = match custom.target {
        CustomTarget::File => !ctx.is_dir && !ctx.is_background,
        CustomTarget::Folder => ctx.is_dir && !ctx.is_background,
        CustomTarget::Background => ctx.is_background,
        CustomTarget::FolderOrBackground => ctx.is_dir || ctx.is_background,
        CustomTarget::Both => true,
    };
    if !target_ok {
        return false;
    }

    if ctx.is_dir || ctx.is_background || custom.extensions.is_empty() {
        return true;
    }

    let Some(ext) = ctx.path.extension().map(|e| e.to_string_lossy().to_lowercase()) else {
        return false;
    };
    custom.extensions.iter().any(|raw| {
        let token = raw.trim().trim_start_matches('.');
        !token.is_empty() && token.eq_ignore_ascii_case(&ext)
    })
}

/// Expande `{path}`, `{dir}`, `{name}`, `{path_unix}`, `{dir_unix}`, `{path_url}` y `{dir_url}`.
pub fn expand_custom_placeholders(template: &str, path: &Path, is_dir: bool) -> String {
    let clean = clean_vscode_target_path(path);
    let path_str = clean.to_string_lossy().into_owned();
    let dir_path = if is_dir {
        clean.clone()
    } else {
        clean
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| clean.clone())
    };
    let dir_str = dir_path.to_string_lossy().into_owned();
    let name_str = clean
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path_str.clone());
    let path_unix = path_str.replace('\\', "/");
    let dir_unix = dir_str.replace('\\', "/");
    let path_url = percent_encode_uri_component(&path_str);
    let dir_url = percent_encode_uri_component(&dir_str);

    template
        .replace("{path_unix}", &path_unix)
        .replace("{dir_unix}", &dir_unix)
        .replace("{path_url}", &path_url)
        .replace("{dir_url}", &dir_url)
        .replace("{path}", &path_str)
        .replace("{dir}", &dir_str)
        .replace("{name}", &name_str)
}

/// Construye la `IntegrationAction::Custom` lista para ejecutar en segundo plano sin shell injection.
pub fn build_custom_action(
    custom: &CustomIntegration,
    path: &Path,
    is_dir: bool,
    wt_exe: Option<PathBuf>,
) -> IntegrationAction {
    let clean = clean_vscode_target_path(path);
    let dir = if is_dir {
        clean
    } else {
        clean
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| clean.clone())
    };
    let command = match custom.kind {
        CustomIntegrationKind::Uri => expand_custom_placeholders(&custom.command, path, is_dir),
        CustomIntegrationKind::Executable | CustomIntegrationKind::Terminal => {
            custom.command.trim().to_owned()
        }
    };
    let args = custom
        .args
        .iter()
        .map(|arg| expand_custom_placeholders(arg, path, is_dir))
        .collect();
    IntegrationAction::Custom {
        kind: custom.kind,
        command,
        args,
        dir,
        wt_exe,
    }
}

/// Agrupa integraciones personalizadas por su campo opcional `group` preservando el orden.
pub fn group_custom_integrations<'a>(
    items: &[&'a CustomIntegration],
) -> (
    Vec<&'a CustomIntegration>,
    Vec<(String, Vec<&'a CustomIntegration>)>,
) {
    let mut standalone = Vec::new();
    let mut groups: Vec<(String, Vec<&'a CustomIntegration>)> = Vec::new();

    for &item in items {
        let group_name = item
            .group
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty());
        if let Some(name) = group_name {
            if let Some((_, list)) = groups
                .iter_mut()
                .find(|(existing, _)| existing.eq_ignore_ascii_case(name))
            {
                list.push(item);
            } else {
                groups.push((name.to_owned(), vec![item]));
            }
        } else {
            standalone.push(item);
        }
    }
    (standalone, groups)
}

/// Convierte una ruta de Windows a estilo Unix/WSL (`/`), eliminando el prefijo `\\?\`.
pub fn to_unix_wsl_path(path: &Path) -> String {
    clean_vscode_target_path(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn standard_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for variable in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
        "ProgramData",
    ] {
        if let Some(value) = env::var_os(variable) {
            let path = PathBuf::from(value);
            if !fs_ops::is_path_on_sleeping_or_remote_drive(&path)
                && path.is_dir()
                && !roots.iter().any(|root| same_path(root, &path))
            {
                roots.push(path);
            }
        }
    }
    roots
}

fn find_standard(roots: &[PathBuf], candidates: &[&str]) -> Option<PathBuf> {
    for root in roots {
        for candidate in candidates {
            let path = root.join(candidate);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for directory in env::split_paths(&path) {
        if fs_ops::is_path_on_sleeping_or_remote_drive(&directory) {
            continue;
        }
        for name in names {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_defender_platform() -> Option<PathBuf> {
    let root = PathBuf::from(env::var_os("ProgramData")?)
        .join("Microsoft")
        .join("Windows Defender")
        .join("Platform");
    let mut directories: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    directories.sort();
    directories.reverse();

    directories
        .into_iter()
        .map(|directory| directory.join("MpCmdRun.exe"))
        .find(|candidate| candidate.is_file())
}

fn active_path(entry: &IntegrationEntry) -> Option<PathBuf> {
    if !entry.enabled || entry.path.as_os_str().is_empty() {
        return None;
    }
    if fs_ops::is_path_on_sleeping_or_remote_drive(&entry.path) {
        return Some(entry.path.clone());
    }
    if !entry.path.is_file() {
        return None;
    }
    Some(entry.path.clone())
}

fn seven_zip_pair(entry: &IntegrationEntry) -> (Option<PathBuf>, Option<PathBuf>) {
    if !entry.enabled || entry.path.as_os_str().is_empty() {
        return (None, None);
    }

    if fs_ops::is_path_on_sleeping_or_remote_drive(&entry.path) {
        let file_name = entry
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase());
        let parent = entry.path.parent();
        if file_name.as_deref() == Some("7zg.exe") {
            return (
                parent.map(|parent| parent.join("7zFM.exe")),
                Some(entry.path.clone()),
            );
        }
        if file_name.as_deref() == Some("7zfm.exe") || entry.path.extension().is_some() {
            return (
                Some(entry.path.clone()),
                parent.map(|parent| parent.join("7zG.exe")),
            );
        }
        return (
            Some(entry.path.join("7zFM.exe")),
            Some(entry.path.join("7zG.exe")),
        );
    }

    if entry.path.is_dir() {
        let fm = existing(entry.path.join("7zFM.exe"));
        let g = existing(entry.path.join("7zG.exe"));
        return (fm, g);
    }
    if !entry.path.is_file() {
        return (None, None);
    }

    let parent = entry.path.parent();
    let configured_is_g = entry
        .path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("7zG.exe"));
    let fm = if configured_is_g {
        parent.and_then(|parent| existing(parent.join("7zFM.exe")))
    } else {
        Some(entry.path.clone())
    };
    let g = if configured_is_g {
        Some(entry.path.clone())
    } else {
        parent.and_then(|parent| existing(parent.join("7zG.exe")))
    };

    (fm, g)
}

fn existing(path: PathBuf) -> Option<PathBuf> {
    path.is_file().then_some(path)
}

fn extension_matches(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|extension| {
        let extension = extension.to_string_lossy();
        extensions
            .iter()
            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
    })
}

/// Ejecuta una acción de integración. Los errores se envían a la UI como aviso.
pub fn spawn_action(ctx: egui::Context, tx: Sender<IntegrationMessage>, action: IntegrationAction) {
    thread::spawn(move || {
        if let IntegrationAction::DefenderScan { exe, paths } = &action {
            let mut failed = false;
            let mut details = Vec::new();
            for path in paths {
                let detail = run_defender_scan(exe, path).unwrap_or_else(|error| {
                    failed = true;
                    error
                });
                details.push(format!("{}\n{detail}", path.display()));
            }
            let detail = details.join("\n\n");
            let result = if failed { Err(detail) } else { Ok(detail) };
            let _ = tx.send(IntegrationMessage::DefenderFinished {
                paths: paths.clone(),
                result,
            });
            ctx.request_repaint();
            return;
        }

        if let Err(text) = run_action(&action) {
            let _ = tx.send(IntegrationMessage::Notice {
                text,
                is_error: true,
            });
            ctx.request_repaint();
        }
    });
}

fn run_action(action: &IntegrationAction) -> Result<(), String> {
    match action {
        IntegrationAction::SevenZipOpen { exe, archive } => spawn_command(exe, |command| {
            command.arg(archive);
        }),
        IntegrationAction::SevenZipExtract { exe, jobs } => {
            let errors: Vec<_> = jobs.iter().filter_map(|(archive, destination)| {
                spawn_command(exe, |command| {
                    command.arg("x").arg(archive).arg(format!("-o{}", destination.display()));
                }).err()
            }).collect();
            if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
        }
        IntegrationAction::SevenZipAdd { exe, archive, source } => spawn_command(exe, |command| {
            command.arg("a").arg(archive).arg(source);
        }),
        IntegrationAction::SevenZipAddWizard { exe, sources } => spawn_command(exe, |command| {
            command.arg("a").arg("-ad").args(sources);
        }),
        IntegrationAction::NotepadPlusPlus { exe, file } => spawn_command(exe, |command| {
            command.arg(file);
        }),
        IntegrationAction::VlcPlay { exe, target } => spawn_command(exe, |command| {
            command.arg(target);
        }),
        IntegrationAction::VlcEnqueue { exe, target } => spawn_command(exe, |command| {
            command.arg("--playlist-enqueue").arg(target);
        }),
        IntegrationAction::VsCode { exe, target } => spawn_vscode(exe, target),
        IntegrationAction::Terminal { shell, dir, wt_exe } => {
            spawn_terminal(*shell, dir, wt_exe.as_deref())
        }
        IntegrationAction::GoogleDrive { path, action } => {
            shell::invoke_google_drive_context_action(
                path,
                matches!(action, GoogleDriveAction::CopyLink),
            )
        }
        IntegrationAction::Custom {
            kind,
            command,
            args,
            dir,
            wt_exe,
        } => spawn_custom_integration(*kind, command, args, dir, wt_exe.as_deref()),
        IntegrationAction::DefenderScan { .. } => unreachable!("Defender se ejecuta aparte"),
    }
}

fn spawn_command(exe: &Path, configure: impl FnOnce(&mut Command)) -> Result<(), String> {
    let mut command = Command::new(exe);
    configure(&mut command);
    command
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("No se pudo iniciar «{}»: {err}", exe.display()))
}

fn is_script_executable(exe: &Path) -> bool {
    exe.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    })
}

/// Si el usuario configuró `code.cmd`, intenta usar el `Code.exe` hermano
/// (normalmente `..\Code.exe`) para evitar el paso intermedio por `cmd.exe`.
fn resolve_vscode_executable(exe: &Path) -> PathBuf {
    if !is_script_executable(exe) {
        return exe.to_path_buf();
    }

    let Some(parent) = exe.parent() else {
        return exe.to_path_buf();
    };
    let mut candidates = Vec::with_capacity(2);
    if let Some(root) = parent.parent() {
        candidates.push(root.join("Code.exe"));
    }
    candidates.push(parent.join("Code.exe"));

    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| exe.to_path_buf())
}

/// Limpia la ruta que se pasa a VS Code: quita el prefijo extendido de Windows
/// (`\\?\` / `\\?\UNC\`) y separadores finales sobrantes, conservando raíces
/// como `C:\`.
fn clean_vscode_target_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let unc_prefix = r"\\?\UNC\";
    let mut clean = if raw.len() >= unc_prefix.len()
        && raw.as_bytes()[..unc_prefix.len()].eq_ignore_ascii_case(unc_prefix.as_bytes())
    {
        format!(r"\\{}", &raw[unc_prefix.len()..])
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };

    while clean.len() > 1 && (clean.ends_with('\\') || clean.ends_with('/')) {
        let without = &clean[..clean.len() - 1];
        let drive_root = {
            let bytes = without.as_bytes();
            bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        };
        if drive_root || without == "\\" || without == "/" {
            break;
        }
        clean.pop();
    }

    PathBuf::from(clean)
}

fn spawn_vscode(exe: &Path, target: &Path) -> Result<(), String> {
    let executable = resolve_vscode_executable(exe);
    let clean_target = clean_vscode_target_path(target);

    let mut command = Command::new(&executable);
    command.arg(&clean_target);
    #[cfg(windows)]
    if is_script_executable(&executable) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command.spawn().map(|_| ()).map_err(|err| {
        let message = format!(
            "No se pudo iniciar VS Code «{}» para «{}»: {err}",
            executable.display(),
            clean_target.display()
        );
        eprintln!("yex: {message}");
        message
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TerminalLaunchSpec {
    program: PathBuf,
    args: Vec<String>,
    elevated: bool,
}

fn build_terminal_spec(
    shell: TerminalShell,
    dir: &Path,
    wt_exe: Option<&Path>,
) -> TerminalLaunchSpec {
    let clean_dir = clean_vscode_target_path(dir);
    let dir_str = clean_dir.to_string_lossy().into_owned();

    if let Some(wt) = wt_exe {
        let profile_exe = match shell {
            TerminalShell::Cmd | TerminalShell::CmdAdmin => "cmd.exe",
            TerminalShell::PowerShell | TerminalShell::PowerShellAdmin => "powershell.exe",
        };
        let elevated = matches!(
            shell,
            TerminalShell::CmdAdmin | TerminalShell::PowerShellAdmin
        );
        return TerminalLaunchSpec {
            program: wt.to_path_buf(),
            args: vec!["-d".to_owned(), dir_str, profile_exe.to_owned()],
            elevated,
        };
    }

    match shell {
        TerminalShell::Cmd => TerminalLaunchSpec {
            program: PathBuf::from("cmd.exe"),
            args: vec!["/K".to_owned()],
            elevated: false,
        },
        TerminalShell::PowerShell => TerminalLaunchSpec {
            program: PathBuf::from("powershell.exe"),
            args: vec![
                "-NoExit".to_owned(),
                "-Command".to_owned(),
                format!("Set-Location -LiteralPath {}", ps_quote(&dir_str)),
            ],
            elevated: false,
        },
        TerminalShell::CmdAdmin => TerminalLaunchSpec {
            program: PathBuf::from("cmd.exe"),
            args: vec!["/K".to_owned(), format!("cd /d \"{dir_str}\"")],
            elevated: true,
        },
        TerminalShell::PowerShellAdmin => TerminalLaunchSpec {
            program: PathBuf::from("powershell.exe"),
            args: vec![
                "-NoExit".to_owned(),
                "-Command".to_owned(),
                format!("Set-Location -LiteralPath {}", ps_quote(&dir_str)),
            ],
            elevated: true,
        },
    }
}

fn format_windows_parameters(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.contains(' ') && !(arg.starts_with('"') && arg.ends_with('"')) {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn spawn_terminal(
    shell: TerminalShell,
    dir: &Path,
    wt_exe: Option<&Path>,
) -> Result<(), String> {
    let clean_dir = clean_vscode_target_path(dir);
    let spec = build_terminal_spec(shell, &clean_dir, wt_exe);
    if spec.elevated {
        let params = format_windows_parameters(&spec.args);
        return shell::launch_elevated(&spec.program, &params, &clean_dir);
    }

    let mut command = Command::new(&spec.program);
    command.args(&spec.args).current_dir(&clean_dir);
    #[cfg(windows)]
    if wt_exe.is_none() {
        command.creation_flags(CREATE_NEW_CONSOLE);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("No se pudo abrir «{}»: {err}", spec.program.display()))
}

fn spawn_custom_integration(
    kind: CustomIntegrationKind,
    command: &str,
    args: &[String],
    dir: &Path,
    wt_exe: Option<&Path>,
) -> Result<(), String> {
    let clean_dir = clean_vscode_target_path(dir);
    match kind {
        CustomIntegrationKind::Uri => shell::open_uri(command),
        CustomIntegrationKind::Executable => {
            let exe = Path::new(command);
            spawn_command(exe, |cmd| {
                cmd.args(args).current_dir(&clean_dir);
                #[cfg(windows)]
                if is_script_executable(exe) {
                    cmd.creation_flags(CREATE_NO_WINDOW);
                }
            })
        }
        CustomIntegrationKind::Terminal => {
            if let Some(wt) = wt_exe {
                spawn_command(wt, |cmd| {
                    cmd.arg("-d").arg(&clean_dir).arg(command).args(args);
                })
            } else {
                let mut cmd = Command::new("cmd.exe");
                cmd.arg("/K")
                    .arg(command)
                    .args(args)
                    .current_dir(&clean_dir);
                #[cfg(windows)]
                cmd.creation_flags(CREATE_NEW_CONSOLE);
                cmd.spawn()
                    .map(|_| ())
                    .map_err(|err| format!("No se pudo abrir «{command}» en terminal: {err}"))
            }
        }
    }
}

fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn run_defender_scan(exe: &Path, path: &Path) -> Result<String, String> {
    let mut command = Command::new(exe);
    command.args(["-Scan", "-ScanType", "3", "-File"]).arg(path);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let output = command
        .output()
        .map_err(|err| format!("No se pudo ejecutar Windows Defender: {err}"))?;
    let code = output.status.code().unwrap_or(-1);
    let stdout = output_text(&output.stdout);
    let stderr = output_text(&output.stderr);
    let detail = if !stdout.is_empty() {
        stdout
    } else if !stderr.is_empty() {
        stderr
    } else if output.status.success() {
        "El análisis terminó sin mensajes adicionales.".to_owned()
    } else {
        format!("MpCmdRun terminó con el código {code}.")
    };

    if output.status.success() {
        Ok(detail)
    } else {
        Err(format!(
            "Windows Defender terminó con el código {code}.\n\n{detail}"
        ))
    }
}

fn output_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .replace('\0', "")
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::IntegrationsConfig;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "yex_integration_test_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&path).expect("crear temporal");
        path
    }

    #[test]
    fn recognises_archives_and_media() {
        assert!(is_archive(Path::new("copia.ZIP")));
        assert!(is_archive(Path::new("datos.tar.gz")));
        assert!(!is_archive(Path::new("nota.txt")));
        assert!(is_media(Path::new("video.MKV"), false));
        assert!(is_media(Path::new("audio.mp3"), false));
        assert!(!is_media(Path::new("imagen.png"), false));
    }

    #[test]
    fn distinguishes_mpeg_transport_stream_from_typescript() {
        let root = temp_dir("transport-stream");
        let text = root.join("source.ts");
        let video = root.join("video.ts");
        let mut packets = [0; 564];
        for packet in packets.chunks_exact_mut(188) {
            packet[0] = 0x47;
            packet[3] = 0x10;
        }
        fs::write(&text, b"export const value = 42;").unwrap();
        fs::write(&video, packets).unwrap();
        assert!(!is_media(&text, file_is_mpeg_ts(&text)));
        assert!(is_media(&video, file_is_mpeg_ts(&video)));
        assert!(vscode_editable(&text));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_names_use_the_file_stem_or_folder_name() {
        assert_eq!(
            archive_name(Path::new(r"C:\docs\informe.txt")),
            "informe.7z"
        );
        assert_eq!(archive_name(Path::new(r"C:\docs\carpeta")), "carpeta.7z");
        assert_eq!(
            archive_stem(Path::new(r"C:\docs\backup.tar.gz")),
            "backup.tar"
        );
    }

    fn wait_for_non_empty_file(path: &Path, timeout: std::time::Duration) -> String {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Ok(content) = fs::read_to_string(path)
                && !content.trim().is_empty()
            {
                return content;
            }
            if std::time::Instant::now() >= deadline {
                return fs::read_to_string(path).unwrap_or_default();
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }

    #[test]
    fn launches_cmd_wrappers_for_vscode() {
        let root = temp_dir("vscode-script");
        let script = root.join("fake-code.cmd");
        let output = root.join("argumento.txt");
        fs::write(&script, format!("@echo %~1>\"{}\"\r\n", output.display())).expect("script");

        spawn_vscode(&script, &root).expect("lanzar script");
        let written = wait_for_non_empty_file(&output, std::time::Duration::from_secs(5));
        assert!(
            written.trim().eq_ignore_ascii_case(&root.to_string_lossy()),
            "argumento inesperado: {written:?}"
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn cleans_vscode_folder_paths_for_launch() {
        assert_eq!(
            clean_vscode_target_path(Path::new(
                r"\\?\C:\Users\Demo\Carpeta con espacios\"
            )),
            PathBuf::from(r"C:\Users\Demo\Carpeta con espacios")
        );
        assert_eq!(
            clean_vscode_target_path(Path::new(r"\\?\UNC\NAS\Media\Proyectos\")),
            PathBuf::from(r"\\NAS\Media\Proyectos")
        );
        assert_eq!(
            clean_vscode_target_path(Path::new(r"\\?\unc\nas\share\Carpeta\\")),
            PathBuf::from(r"\\nas\share\Carpeta")
        );
        assert_eq!(
            clean_vscode_target_path(Path::new(r"C:\")),
            PathBuf::from(r"C:\")
        );
        assert_eq!(
            clean_vscode_target_path(Path::new(r"\\?\C:\")),
            PathBuf::from(r"C:\")
        );
        assert_eq!(
            clean_vscode_target_path(Path::new(r"C:\Program Files\Mi Proyecto\\")),
            PathBuf::from(r"C:\Program Files\Mi Proyecto")
        );

    }

    #[test]
    fn prefers_code_exe_next_to_code_cmd_wrapper() {
        let root = temp_dir("vscode-resolve");
        let bin = root.join("bin");
        fs::create_dir_all(&bin).expect("bin");
        let script = bin.join("code.cmd");
        let exe = root.join("Code.exe");
        fs::write(&script, b"x").expect("script");

        assert_eq!(resolve_vscode_executable(&script), script);
        fs::write(&exe, b"x").expect("exe");
        assert_eq!(resolve_vscode_executable(&script), exe);

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn launches_vscode_folder_with_clean_argument() {
        let root = temp_dir("vscode-folder");
        let script_dir = root.join("VS Code bin");
        fs::create_dir_all(&script_dir).expect("script dir");
        let script = script_dir.join("fake-code.cmd");
        let output = root.join("argumento.txt");
        fs::write(&script, format!("@echo %~1>\"{}\"\r\n", output.display())).expect("script");

        let folder = root.join("Carpeta con espacios");
        fs::create_dir_all(&folder).expect("folder");
        let extended = PathBuf::from(format!(r"\\?\{}\", folder.display()));

        spawn_vscode(&script, &extended).expect("lanzar script");
        let written = wait_for_non_empty_file(&output, std::time::Duration::from_secs(5));
        assert_eq!(written.trim(), folder.to_string_lossy());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn available_integrations_require_enabled_existing_paths() {
        let root = temp_dir("available");
        let seven_fm = root.join("7zFM.exe");
        let seven_g = root.join("7zG.exe");
        let code = root.join("Code.exe");
        fs::write(&seven_fm, b"x").expect("7zFM");
        fs::write(&seven_g, b"x").expect("7zG");
        fs::write(&code, b"x").expect("Code");

        let config = IntegrationsConfig {
            seven_zip: IntegrationEntry {
                enabled: true,
                path: seven_fm.clone(),
            },
            vscode: IntegrationEntry {
                enabled: true,
                path: code.clone(),
            },
            terminal: false,
            ..IntegrationsConfig::default()
        };
        let available = AvailableIntegrations::from_config(&config);

        assert_eq!(available.seven_zip_fm.as_deref(), Some(seven_fm.as_path()));
        assert_eq!(available.seven_zip_g.as_deref(), Some(seven_g.as_path()));
        assert_eq!(available.vscode.as_deref(), Some(code.as_path()));
        assert!(!available.terminal);

        let from_g = IntegrationsConfig {
            seven_zip: IntegrationEntry {
                enabled: true,
                path: seven_g.clone(),
            },
            ..IntegrationsConfig::default()
        };
        let available = AvailableIntegrations::from_config(&from_g);
        assert!(available.seven_zip_fm.is_some());
        assert_eq!(available.seven_zip_g.as_deref(), Some(seven_g.as_path()));

        let disabled = IntegrationsConfig {
            seven_zip: IntegrationEntry {
                enabled: false,
                path: seven_fm,
            },
            ..IntegrationsConfig::default()
        };
        let available = AvailableIntegrations::from_config(&disabled);
        assert!(!available.seven_zip_available());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn terminal_spec_uses_windows_terminal_when_available_and_falls_back_cleanly() {
        let dir = Path::new(r"\\?\E:\DevelopProjects\yex\");
        let wt = Path::new(r"C:\Users\demo\AppData\Local\Microsoft\WindowsApps\wt.exe");

        let wt_cmd = build_terminal_spec(TerminalShell::Cmd, dir, Some(wt));
        assert_eq!(wt_cmd.program, wt);
        assert_eq!(wt_cmd.args, vec!["-d", r"E:\DevelopProjects\yex", "cmd.exe"]);
        assert!(!wt_cmd.elevated);

        let wt_ps_admin = build_terminal_spec(TerminalShell::PowerShellAdmin, dir, Some(wt));
        assert_eq!(wt_ps_admin.program, wt);
        assert_eq!(
            wt_ps_admin.args,
            vec!["-d", r"E:\DevelopProjects\yex", "powershell.exe"]
        );
        assert!(wt_ps_admin.elevated);

        let classic_cmd = build_terminal_spec(TerminalShell::Cmd, dir, None);
        assert_eq!(classic_cmd.program, Path::new("cmd.exe"));
        assert!(!classic_cmd.elevated);

        let classic_ps_admin = build_terminal_spec(TerminalShell::PowerShellAdmin, dir, None);
        assert_eq!(classic_ps_admin.program, Path::new("powershell.exe"));
        assert!(classic_ps_admin.elevated);
    }

    #[test]
    fn custom_integrations_filter_by_target_extensions_multiple_and_group_cleanly() {
        let file_tool = CustomIntegration {
            name: "Lint Rust".to_owned(),
            enabled: true,
            group: None,
            kind: CustomIntegrationKind::Executable,
            command: r"C:\Tools\tool.exe".to_owned(),
            args: vec![
                "--dir".to_owned(),
                "{dir}".to_owned(),
                "--name".to_owned(),
                "{name}".to_owned(),
                "--path".to_owned(),
                "{path}".to_owned(),
                "--unix".to_owned(),
                "{path_unix}".to_owned(),
            ],
            target: CustomTarget::File,
            allow_multiple: false,
            extensions: vec![".rs".to_owned(), "toml".to_owned()],
            show_in_context_menu: true,
            show_in_palette: true,
        };
        let ai_uri = CustomIntegration {
            name: "Claude Desktop".to_owned(),
            enabled: true,
            group: Some("Abrir con IA".to_owned()),
            kind: CustomIntegrationKind::Uri,
            command: "claude://code/new?folder={path_url}".to_owned(),
            args: Vec::new(),
            target: CustomTarget::FolderOrBackground,
            allow_multiple: false,
            extensions: Vec::new(),
            show_in_context_menu: true,
            show_in_palette: true,
        };
        let ai_cli = CustomIntegration {
            name: "Codex CLI".to_owned(),
            enabled: true,
            group: Some("abrir con ia".to_owned()),
            kind: CustomIntegrationKind::Terminal,
            command: "codex".to_owned(),
            args: vec!["--cd".to_owned(), "{dir}".to_owned()],
            target: CustomTarget::FolderOrBackground,
            allow_multiple: false,
            extensions: Vec::new(),
            show_in_context_menu: true,
            show_in_palette: true,
        };

        let file_ctx = CustomTargetContext {
            path: Path::new(r"\\?\E:\Mi Proyecto\main.rs"),
            is_dir: false,
            is_background: false,
            is_multiple: false,
        };
        assert!(custom_integration_matches(&file_tool, &file_ctx));
        assert!(!custom_integration_matches(&ai_uri, &file_ctx));

        let multi_ctx = CustomTargetContext {
            is_multiple: true,
            ..file_ctx
        };
        assert!(!custom_integration_matches(&file_tool, &multi_ctx));

        let bg_ctx = CustomTargetContext {
            path: Path::new(r"\\?\E:\Mi Proyecto\"),
            is_dir: true,
            is_background: true,
            is_multiple: false,
        };
        assert!(!custom_integration_matches(&file_tool, &bg_ctx));
        assert!(custom_integration_matches(&ai_uri, &bg_ctx));
        assert!(custom_integration_matches(&ai_cli, &bg_ctx));

        // Expansión de placeholders en Executable y URI.
        let IntegrationAction::Custom { command, args, .. } =
            build_custom_action(&file_tool, file_ctx.path, false, None)
        else {
            panic!("se esperaba Custom");
        };
        assert_eq!(command, r"C:\Tools\tool.exe");
        assert_eq!(
            args,
            vec![
                "--dir",
                r"E:\Mi Proyecto",
                "--name",
                "main.rs",
                "--path",
                r"E:\Mi Proyecto\main.rs",
                "--unix",
                "E:/Mi Proyecto/main.rs",
            ]
        );

        let IntegrationAction::Custom { command, .. } =
            build_custom_action(&ai_uri, bg_ctx.path, true, None)
        else {
            panic!("se esperaba Custom URI");
        };
        assert_eq!(command, "claude://code/new?folder=E%3A%5CMi%20Proyecto");

        // Agrupación case-insensitive por `group`.
        let (standalone, groups) = group_custom_integrations(&[&file_tool, &ai_uri, &ai_cli]);
        assert_eq!(standalone.len(), 1);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, "Abrir con IA");
        assert_eq!(groups[0].1.len(), 2);
    }

    #[test]
    fn google_drive_and_unix_wsl_path_helpers_work() {
        let roots = vec![PathBuf::from(r"G:\")];
        assert!(is_google_drive_path(
            Path::new(r"G:\Mi unidad\proyecto\doc.pdf"),
            &roots
        ));
        assert!(!is_google_drive_path(
            Path::new(r"E:\DevelopProjects\yex"),
            &roots
        ));
        assert_eq!(
            to_unix_wsl_path(Path::new(r"\\?\E:\DevelopProjects\yex\src\main.rs")),
            "E:/DevelopProjects/yex/src/main.rs"
        );
    }

    #[test]
    fn notepad_falls_back_to_windows_notepad_when_notepad_plus_plus_missing() {
        let mut avail = AvailableIntegrations {
            notepad_plus_plus: None,
            notepad_fallback: Some(PathBuf::from(r"C:\Windows\System32\notepad.exe")),
            ..Default::default()
        };
        assert_eq!(
            avail.effective_notepad(),
            Some(Path::new(r"C:\Windows\System32\notepad.exe"))
        );

        avail.notepad_plus_plus = Some(PathBuf::from(r"C:\Program Files\Notepad++\notepad++.exe"));
        assert_eq!(
            avail.effective_notepad(),
            Some(Path::new(r"C:\Program Files\Notepad++\notepad++.exe"))
        );
    }

    #[test]
    fn documented_toml_examples_deserialize_with_real_config_and_expand_placeholders() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let sample_file = Path::new(r"\\?\E:\Projects\My App\README.md");
        let sample_dir = Path::new(r"\\?\E:\Projects\My App\");

        for rel in [
            "llms.txt",
            "docs/configuration.md",
            "docs/custom-integrations.md",
        ] {
            let text = std::fs::read_to_string(root.join(rel))
                .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
            let mut in_toml = false;
            let mut current = String::new();
            let mut block_idx = 0usize;

            for line in text.lines() {
                let trimmed = line.trim();
                if !in_toml {
                    if trimmed == "```toml" {
                        in_toml = true;
                        current.clear();
                    }
                } else if trimmed == "```" {
                    in_toml = false;
                    let cfg: crate::config::Config = toml::from_str(&current).unwrap_or_else(|err| {
                        panic!("Config failed to deserialize {rel} block #{block_idx}: {err}")
                    });
                    for custom in &cfg.custom_integrations {
                        let (target_path, is_dir) = match custom.target {
                            crate::config::CustomTarget::File => (sample_file, false),
                            _ => (sample_dir, true),
                        };
                        let IntegrationAction::Custom { command, args, .. } =
                            build_custom_action(custom, target_path, is_dir, None)
                        else {
                            panic!("expected IntegrationAction::Custom");
                        };
                        assert!(
                            !command.contains('{') && !command.contains('}'),
                            "unexpanded placeholder in command '{command}' ({rel} block #{block_idx})"
                        );
                        for arg in &args {
                            assert!(
                                !arg.contains('{') && !arg.contains('}'),
                                "unexpanded placeholder in arg '{arg}' ({rel} block #{block_idx})"
                            );
                        }
                    }
                    block_idx += 1;
                } else {
                    current.push_str(line);
                    current.push('\n');
                }
            }
            assert!(block_idx > 0, "expected TOML blocks in {rel}");
        }
    }

    struct GoogleDriveProbe {
        mask: u32,
        types: std::collections::HashMap<char, u32>,
        power: std::collections::HashMap<char, fs_ops::DrivePowerState>,
        labels: std::collections::HashMap<char, String>,
        label_calls: std::collections::HashMap<char, std::sync::Arc<std::sync::atomic::AtomicUsize>>,
        space_calls: std::collections::HashMap<char, std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    }

    impl GoogleDriveProbe {
        fn new(mask: u32) -> Self {
            Self {
                mask,
                types: std::collections::HashMap::new(),
                power: std::collections::HashMap::new(),
                labels: std::collections::HashMap::new(),
                label_calls: std::collections::HashMap::new(),
                space_calls: std::collections::HashMap::new(),
            }
        }

        fn with_drive(
            mut self,
            letter: char,
            drive_type: u32,
            power: fs_ops::DrivePowerState,
            label: &str,
        ) -> Self {
            let letter = letter.to_ascii_uppercase();
            self.types.insert(letter, drive_type);
            self.power.insert(letter, power);
            self.labels.insert(letter, label.to_owned());
            self.label_calls
                .entry(letter)
                .or_default()
                .store(0, std::sync::atomic::Ordering::SeqCst);
            self.space_calls
                .entry(letter)
                .or_default()
                .store(0, std::sync::atomic::Ordering::SeqCst);
            self
        }

        fn label_calls(&self, letter: char) -> usize {
            self.label_calls
                .get(&letter.to_ascii_uppercase())
                .map_or(0, |counter| counter.load(std::sync::atomic::Ordering::SeqCst))
        }
    }

    impl fs_ops::DriveProbeProvider for GoogleDriveProbe {
        fn logical_drive_mask(&self) -> u32 {
            self.mask
        }

        fn drive_type(&self, letter: char) -> u32 {
            self.types
                .get(&letter.to_ascii_uppercase())
                .copied()
                .unwrap_or(fs_ops::DRIVE_UNKNOWN)
        }

        fn power_state(&self, letter: char) -> fs_ops::DrivePowerState {
            self.power
                .get(&letter.to_ascii_uppercase())
                .copied()
                .unwrap_or(fs_ops::DrivePowerState::Unknown)
        }

        fn volume_label(&self, path: &Path) -> Option<String> {
            let letter = crate::network::drive_letter(path)?;
            if let Some(counter) = self.label_calls.get(&letter) {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            self.labels.get(&letter).cloned()
        }

        fn disk_space(&self, path: &Path) -> Option<(u64, u64)> {
            let letter = crate::network::drive_letter(path)?;
            if let Some(counter) = self.space_calls.get(&letter) {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Some((100, 50))
        }
    }

    fn test_drive_mask(letters: &[char]) -> u32 {
        letters.iter().fold(0u32, |mask, letter| {
            mask | (1u32 << (*letter as u32 - 'A' as u32))
        })
    }

    #[test]
    fn google_drive_detection_skips_sleeping_fixed_and_remote_drives() {
        let probe = GoogleDriveProbe::new(test_drive_mask(&['C', 'F', 'G', 'Y']))
            .with_drive(
                'C',
                fs_ops::DRIVE_FIXED,
                fs_ops::DrivePowerState::On,
                "Windows",
            )
            .with_drive(
                'F',
                fs_ops::DRIVE_FIXED,
                fs_ops::DrivePowerState::Sleeping,
                "Archive",
            )
            .with_drive(
                'G',
                fs_ops::DRIVE_FIXED,
                fs_ops::DrivePowerState::On,
                "Google Drive",
            )
            .with_drive(
                'Y',
                fs_ops::DRIVE_REMOTE,
                fs_ops::DrivePowerState::On,
                "Remote",
            );

        let roots = detect_google_drive_roots_with(&probe, false, Vec::new(), None);
        assert_eq!(roots, vec![PathBuf::from(r"G:\")]);
        assert_eq!(probe.label_calls('F'), 0);
        assert_eq!(probe.label_calls('Y'), 0);
        assert_eq!(probe.label_calls('G'), 1);
    }
}
