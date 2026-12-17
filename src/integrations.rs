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
    AiLaunchMode, AiToolConfig, AiToolKind, CustomIntegration, CustomTargetKind, IntegrationEntry,
    IntegrationsConfig,
};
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
    AiCli(AiToolKind),
    CustomNew,
    CustomEdit(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoogleDriveAction {
    OpenInDrive,
    CopyLink,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AiToolAvailability {
    pub gui_protocol: Option<&'static str>,
    pub cli: Option<PathBuf>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableAiTool {
    pub kind: AiToolKind,
    pub mode: AiLaunchMode,
    pub exe: PathBuf,
    pub gui_protocol: Option<&'static str>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DetectedIntegrations {
    pub seven_zip: Option<PathBuf>,
    pub notepad_plus_plus: Option<PathBuf>,
    pub vlc: Option<PathBuf>,
    pub windows_defender: Option<PathBuf>,
    pub vscode: Option<PathBuf>,
    pub windows_terminal: Option<PathBuf>,
    pub ai_claude: AiToolAvailability,
    pub ai_codex: AiToolAvailability,
    pub ai_opencode: AiToolAvailability,
    pub ai_antigravity: AiToolAvailability,
    pub google_drive_roots: Vec<PathBuf>,
}

impl DetectedIntegrations {
    pub fn ai_tool(&self, kind: AiToolKind) -> &AiToolAvailability {
        match kind {
            AiToolKind::Claude => &self.ai_claude,
            AiToolKind::Codex => &self.ai_codex,
            AiToolKind::OpenCode => &self.ai_opencode,
            AiToolKind::Antigravity => &self.ai_antigravity,
        }
    }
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
    pub ai_tools: Vec<AvailableAiTool>,
    pub ai_gui_protocols: [bool; 4],
    pub opencode_version: Option<String>,
    pub google_drive_roots: Vec<PathBuf>,
    pub custom: Vec<CustomIntegration>,
}

impl AvailableIntegrations {
    #[cfg(test)]
    pub fn from_config(config: &IntegrationsConfig) -> Self {
        Self::from_config_with_cached(config, None, Vec::new(), [false; 4], None)
    }

    pub fn from_config_with_cached(
        config: &IntegrationsConfig,
        cached_wt: Option<PathBuf>,
        cached_gdrive_roots: Vec<PathBuf>,
        cached_ai_gui_protocols: [bool; 4],
        cached_opencode_version: Option<String>,
    ) -> Self {
        let (seven_zip_fm, seven_zip_g) = seven_zip_pair(&config.seven_zip);
        let notepad_plus_plus = active_path(&config.notepad_plus_plus);
        let notepad_fallback = find_windows_notepad();

        let mut ai_tools = Vec::new();
        for (idx, kind) in AiToolKind::ALL.iter().enumerate() {
            let gui_detected = cached_ai_gui_protocols[idx];
            if let Some((mode, exe, gui_protocol)) =
                resolve_ai_tool_launch(config.ai_tools.get(*kind), *kind, gui_detected)
            {
                let version = (*kind == AiToolKind::OpenCode)
                    .then(|| cached_opencode_version.clone())
                    .flatten();
                ai_tools.push(AvailableAiTool {
                    kind: *kind,
                    mode,
                    exe,
                    gui_protocol,
                    version,
                });
            }
        }

        let custom = config
            .custom
            .iter()
            .filter(|entry| {
                !entry.name.trim().is_empty() && !entry.executable.as_os_str().is_empty()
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
            ai_tools,
            ai_gui_protocols: cached_ai_gui_protocols,
            opencode_version: cached_opencode_version,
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
    AiTool {
        kind: AiToolKind,
        mode: AiLaunchMode,
        exe: PathBuf,
        dir: PathBuf,
        wt_exe: Option<PathBuf>,
    },
    Custom {
        exe: PathBuf,
        args: Vec<String>,
        dir: PathBuf,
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
pub fn spawn_detect_integrations(ctx: egui::Context, tx: Sender<IntegrationMessage>) {
    thread::spawn(move || {
        let detected = detect_integrations();
        let _ = tx.send(IntegrationMessage::Detected { detected });
        ctx.request_repaint();
    });
}

/// Resuelve en segundo plano qué integraciones configuradas existen realmente,
/// preservando las rutas/protocolos ya detectados sin reescanear.
pub fn spawn_refresh_available(
    ctx: egui::Context,
    tx: Sender<IntegrationMessage>,
    config: IntegrationsConfig,
    cached_wt: Option<PathBuf>,
    cached_gdrive_roots: Vec<PathBuf>,
    cached_ai_gui_protocols: [bool; 4],
    cached_opencode_version: Option<String>,
) {
    thread::spawn(move || {
        let available = AvailableIntegrations::from_config_with_cached(
            &config,
            cached_wt,
            cached_gdrive_roots,
            cached_ai_gui_protocols,
            cached_opencode_version,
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

/// Protocolo URI verificado para los modos GUI soportados (Antigravity GUI descartado).
pub const fn ai_gui_protocol(kind: AiToolKind) -> Option<&'static str> {
    match kind {
        AiToolKind::Claude => Some("claude"),
        AiToolKind::Codex => Some("codex"),
        AiToolKind::OpenCode => Some("opencode"),
        AiToolKind::Antigravity => None,
    }
}

/// Genera el deep link URL-encoded para abrir una carpeta exacta en el modo GUI verificado.
pub fn build_ai_gui_uri(kind: AiToolKind, dir: &Path) -> Option<String> {
    let clean = clean_vscode_target_path(dir);
    let encoded = percent_encode_uri_component(&clean.to_string_lossy());
    match kind {
        AiToolKind::Claude => Some(format!("claude://code/new?folder={encoded}")),
        AiToolKind::Codex => Some(format!("codex://threads/new?path={encoded}")),
        AiToolKind::OpenCode => Some(format!("opencode://open-project?directory={encoded}")),
        AiToolKind::Antigravity => None,
    }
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

fn cli_search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        if dir.is_dir() && !dirs.iter().any(|existing| same_path(existing, &dir)) {
            dirs.push(dir);
        }
    };

    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            push_unique(dir);
        }
    }
    if let Some(home) = env::var_os("USERPROFILE").map(PathBuf::from) {
        push_unique(home.join(".local").join("bin"));
        push_unique(home.join(".opencode").join("bin"));
    }
    if let Some(appdata) = env::var_os("APPDATA").map(PathBuf::from) {
        push_unique(appdata.join("npm"));
    }
    if let Some(pf) = env::var_os("ProgramFiles").map(PathBuf::from) {
        push_unique(pf.join("nodejs"));
    }
    dirs
}

/// Busca todos los ejecutables `.exe`/`.cmd`/`.bat` para `stem` en `dirs` sin duplicados.
pub(crate) fn find_cli_candidates_in_dirs(dirs: &[PathBuf], stem: &str) -> Vec<PathBuf> {
    let names = [
        format!("{stem}.exe"),
        format!("{stem}.cmd"),
        format!("{stem}.bat"),
    ];
    let mut found: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() && !found.iter().any(|p| same_path(p, &candidate)) {
                found.push(candidate);
            }
        }
    }
    found
}

/// Extrae `(major, minor, patch)` de la salida de `--version` (ej. `opencode 2.1.4` o `v1.4.0`).
pub(crate) fn parse_semver_triple(output: &str) -> Option<(u64, u64, u64)> {
    for token in output.split(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
        let trimmed = token.trim_start_matches(['v', 'V']);
        let mut parts = trimmed.split('.');
        let Some(major) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let Some(minor) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        return Some((major, minor, patch));
    }
    None
}

fn probe_cli_version(exe: &Path) -> Option<String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => return None,
        }
    }
    let output = child.wait_with_output().ok()?;
    let text = output_text(&output.stdout);
    let text = if text.is_empty() {
        output_text(&output.stderr)
    } else {
        text
    };
    let line = text.lines().next().map(str::trim).unwrap_or_default();
    (!line.is_empty()).then(|| line.to_owned())
}

/// Selecciona el mejor candidato de OpenCode CLI priorizando siempre `2.x` sobre `1.x`.
pub(crate) fn select_best_opencode_candidate(
    candidates_with_versions: Vec<(PathBuf, Option<String>)>,
) -> Option<(PathBuf, Option<String>)> {
    candidates_with_versions
        .into_iter()
        .max_by_key(|(_, ver)| {
            let triple = ver.as_deref().and_then(parse_semver_triple);
            let is_v2_plus = u8::from(triple.is_some_and(|(maj, _, _)| maj >= 2));
            (is_v2_plus, triple.unwrap_or((0, 0, 0)))
        })
}

fn detect_integrations() -> DetectedIntegrations {
    let roots = standard_roots();
    let cli_dirs = cli_search_dirs();

    let claude_cli = find_cli_candidates_in_dirs(&cli_dirs, "claude")
        .into_iter()
        .next();
    let codex_cli = find_cli_candidates_in_dirs(&cli_dirs, "codex")
        .into_iter()
        .next();
    let agy_cli = find_cli_candidates_in_dirs(&cli_dirs, "agy")
        .into_iter()
        .next();

    let opencode_candidates = find_cli_candidates_in_dirs(&cli_dirs, "opencode");
    let opencode_probed: Vec<(PathBuf, Option<String>)> = opencode_candidates
        .into_iter()
        .map(|path| {
            let ver = probe_cli_version(&path);
            (path, ver)
        })
        .collect();
    let (opencode_cli, opencode_version) =
        match select_best_opencode_candidate(opencode_probed) {
            Some((path, ver)) => (Some(path), ver),
            None => (None, None),
        };

    let detect_proto = |kind: AiToolKind| {
        ai_gui_protocol(kind).filter(|scheme| shell::is_uri_protocol_registered(scheme))
    };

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
        ai_claude: AiToolAvailability {
            gui_protocol: detect_proto(AiToolKind::Claude),
            cli: claude_cli,
            version: None,
        },
        ai_codex: AiToolAvailability {
            gui_protocol: detect_proto(AiToolKind::Codex),
            cli: codex_cli,
            version: None,
        },
        ai_opencode: AiToolAvailability {
            gui_protocol: detect_proto(AiToolKind::OpenCode),
            cli: opencode_cli,
            version: opencode_version,
        },
        ai_antigravity: AiToolAvailability {
            gui_protocol: None,
            cli: agy_cli,
            version: None,
        },
        google_drive_roots: detect_google_drive_roots(),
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

fn detect_google_drive_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};

        for letter in b'C'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", letter as char));
            let wide: Vec<u16> = root
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: `wide` es UTF-16 terminado en nulo válido durante `GetDriveTypeW`.
            let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
            if drive_type <= 1 {
                continue;
            }
            let mut label = [0u16; 261];
            // SAFETY: `wide` es UTF-16 terminado en nulo y `label` tiene capacidad `label.len()`.
            let ok = unsafe {
                GetVolumeInformationW(
                    wide.as_ptr(),
                    label.as_mut_ptr(),
                    u32::try_from(label.len()).unwrap_or(261),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            if ok != 0 {
                let end = label.iter().position(|&c| c == 0).unwrap_or(label.len());
                let name = String::from_utf16_lossy(&label[..end]);
                if name.to_ascii_lowercase().contains("google drive") {
                    roots.push(root);
                }
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        let mirror = home.join("Google Drive");
        if mirror.is_dir() && !roots.iter().any(|existing| same_path(existing, &mirror)) {
            roots.push(mirror);
        }
    }
    roots
}

pub fn is_google_drive_path(path: &Path, roots: &[PathBuf]) -> bool {
    let clean = clean_vscode_target_path(path);
    roots.iter().any(|root| path_is_within(&clean, root))
}

pub fn resolve_ai_tool_launch(
    cfg: &AiToolConfig,
    kind: AiToolKind,
    gui_protocol_registered: bool,
) -> Option<(AiLaunchMode, PathBuf, Option<&'static str>)> {
    if !cfg.enabled {
        return None;
    }
    let gui_proto = (kind.supports_gui() && gui_protocol_registered)
        .then(|| ai_gui_protocol(kind))
        .flatten();
    let cli = (!cfg.cli_path.as_os_str().is_empty() && cfg.cli_path.is_file())
        .then(|| cfg.cli_path.clone());

    if !kind.supports_gui() {
        return cli.map(|p| (AiLaunchMode::Cli, p, None));
    }

    match cfg.mode {
        AiLaunchMode::Gui => gui_proto
            .map(|proto| (AiLaunchMode::Gui, PathBuf::new(), Some(proto)))
            .or_else(|| cli.map(|p| (AiLaunchMode::Cli, p, None))),
        AiLaunchMode::Cli => cli
            .map(|p| (AiLaunchMode::Cli, p, None))
            .or_else(|| gui_proto.map(|proto| (AiLaunchMode::Gui, PathBuf::new(), Some(proto)))),
    }
}

/// Comprueba si una integración personalizada aplica a `path` según tipo y extensiones.
pub fn custom_integration_matches(
    custom: &CustomIntegration,
    path: &Path,
    is_dir: bool,
) -> bool {
    if custom.name.trim().is_empty() || custom.executable.as_os_str().is_empty() {
        return false;
    }
    match custom.target_kind {
        CustomTargetKind::FilesOnly if is_dir => return false,
        CustomTargetKind::FoldersOnly if !is_dir => return false,
        _ => {}
    }

    if is_dir || custom.extensions.trim().is_empty() {
        return true;
    }

    let Some(ext) = path.extension().map(|e| e.to_string_lossy().to_lowercase()) else {
        return false;
    };
    custom.extensions.split([',', ';', ' ']).any(|raw| {
        let token = raw.trim().trim_start_matches('.');
        !token.is_empty() && token.eq_ignore_ascii_case(&ext)
    })
}

/// Expande `{path}`, `{dir}` y `{name}` de forma segura en argumentos separados (sin inyección de shell).
pub fn expand_custom_args(template: &str, path: &Path, is_dir: bool) -> Vec<String> {
    let clean = clean_vscode_target_path(path);
    let path_str = clean.to_string_lossy().into_owned();
    let dir_str = if is_dir {
        path_str.clone()
    } else {
        clean
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| path_str.clone())
    };
    let name_str = clean
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path_str.clone());

    split_quoted_args(template)
        .into_iter()
        .map(|token| {
            token
                .replace("{path}", &path_str)
                .replace("{dir}", &dir_str)
                .replace("{name}", &name_str)
        })
        .collect()
}

fn split_quoted_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;

    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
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
            if path.is_dir() && !roots.iter().any(|root| same_path(root, &path)) {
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
    if !entry.enabled || !entry.path.is_file() {
        return None;
    }
    Some(entry.path.clone())
}

fn seven_zip_pair(entry: &IntegrationEntry) -> (Option<PathBuf>, Option<PathBuf>) {
    if !entry.enabled || entry.path.as_os_str().is_empty() {
        return (None, None);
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
        IntegrationAction::AiTool {
            kind,
            mode,
            exe,
            dir,
            wt_exe,
        } => spawn_ai_tool(*kind, *mode, exe, dir, wt_exe.as_deref()),
        IntegrationAction::Custom { exe, args, dir } => {
            let clean_dir = clean_vscode_target_path(dir);
            spawn_command(exe, |command| {
                command.args(args).current_dir(&clean_dir);
                #[cfg(windows)]
                if is_script_executable(exe) {
                    command.creation_flags(CREATE_NO_WINDOW);
                }
            })
        }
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

fn spawn_ai_tool(
    kind: AiToolKind,
    mode: AiLaunchMode,
    exe: &Path,
    dir: &Path,
    wt_exe: Option<&Path>,
) -> Result<(), String> {
    let clean_dir = clean_vscode_target_path(dir);
    match mode {
        AiLaunchMode::Gui => {
            let uri = build_ai_gui_uri(kind, &clean_dir).ok_or_else(|| {
                format!(
                    "{} no dispone de modo GUI compatible con apertura de carpeta.",
                    kind.display_name()
                )
            })?;
            shell::open_uri(&uri)
        }
        AiLaunchMode::Cli => {
            let extra_args: Vec<String> = match kind {
                AiToolKind::Codex => vec!["--cd".to_owned(), clean_dir.to_string_lossy().into_owned()],
                AiToolKind::OpenCode => vec![clean_dir.to_string_lossy().into_owned()],
                AiToolKind::Claude | AiToolKind::Antigravity => Vec::new(),
            };
            if let Some(wt) = wt_exe {
                spawn_command(wt, |command| {
                    command.arg("-d").arg(&clean_dir).arg(exe).args(&extra_args);
                })
            } else {
                let mut command = Command::new("cmd.exe");
                command
                    .arg("/K")
                    .arg(exe)
                    .args(&extra_args)
                    .current_dir(&clean_dir);
                #[cfg(windows)]
                command.creation_flags(CREATE_NEW_CONSOLE);
                command
                    .spawn()
                    .map(|_| ())
                    .map_err(|err| format!("No se pudo abrir «{}»: {err}", exe.display()))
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
    fn ai_tool_launch_respects_gui_vs_cli_mode_and_discards_antigravity_gui() {
        let root = temp_dir("ai_mode");
        let cli = root.join("claude.cmd");
        let agy = root.join("agy.cmd");
        fs::write(&cli, b"x").expect("cli");
        fs::write(&agy, b"x").expect("agy");

        let mut cfg = AiToolConfig {
            enabled: true,
            mode: AiLaunchMode::Cli,
            gui_path: PathBuf::new(),
            cli_path: cli.clone(),
        };
        assert_eq!(
            resolve_ai_tool_launch(&cfg, AiToolKind::Claude, true),
            Some((AiLaunchMode::Cli, cli.clone(), None))
        );

        cfg.mode = AiLaunchMode::Gui;
        assert_eq!(
            resolve_ai_tool_launch(&cfg, AiToolKind::Claude, true),
            Some((AiLaunchMode::Gui, PathBuf::new(), Some("claude")))
        );

        // Si el protocolo GUI no está registrado, cae al CLI.
        assert_eq!(
            resolve_ai_tool_launch(&cfg, AiToolKind::Claude, false),
            Some((AiLaunchMode::Cli, cli, None))
        );

        // Antigravity GUI está descartado: siempre usa CLI `agy`.
        let agy_cfg = AiToolConfig {
            enabled: true,
            mode: AiLaunchMode::Gui,
            gui_path: PathBuf::new(),
            cli_path: agy.clone(),
        };
        assert_eq!(
            resolve_ai_tool_launch(&agy_cfg, AiToolKind::Antigravity, true),
            Some((AiLaunchMode::Cli, agy, None))
        );
        assert_eq!(ai_gui_protocol(AiToolKind::Antigravity), None);
        assert_eq!(
            build_ai_gui_uri(AiToolKind::Antigravity, Path::new(r"E:\repo")),
            None
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn finds_cli_executables_across_dirs_and_prioritizes_opencode_v2_over_v1() {
        let root = temp_dir("opencode_prio");
        let dir_v1 = root.join("local_bin");
        let dir_v2 = root.join("nodejs");
        fs::create_dir_all(&dir_v1).expect("dir_v1");
        fs::create_dir_all(&dir_v2).expect("dir_v2");
        let v1_exe = dir_v1.join("opencode.exe");
        let v2_cmd = dir_v2.join("opencode.cmd");
        fs::write(&v1_exe, b"x").expect("v1");
        fs::write(&v2_cmd, b"x").expect("v2");

        let found = find_cli_candidates_in_dirs(&[dir_v1, dir_v2], "opencode");
        assert_eq!(found, vec![v1_exe.clone(), v2_cmd.clone()]);

        let best = select_best_opencode_candidate(vec![
            (v1_exe, Some("opencode 1.4.2".to_owned())),
            (v2_cmd.clone(), Some("opencode 2.0.1".to_owned())),
        ]);
        assert_eq!(best, Some((v2_cmd, Some("opencode 2.0.1".to_owned()))));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn builds_url_encoded_gui_deep_links_for_verified_protocols() {
        let dir = Path::new(r"\\?\E:\Mi Proyecto\yex\");
        assert_eq!(
            build_ai_gui_uri(AiToolKind::Claude, dir).as_deref(),
            Some("claude://code/new?folder=E%3A%5CMi%20Proyecto%5Cyex")
        );
        assert_eq!(
            build_ai_gui_uri(AiToolKind::Codex, dir).as_deref(),
            Some("codex://threads/new?path=E%3A%5CMi%20Proyecto%5Cyex")
        );
        assert_eq!(
            build_ai_gui_uri(AiToolKind::OpenCode, dir).as_deref(),
            Some("opencode://open-project?directory=E%3A%5CMi%20Proyecto%5Cyex")
        );
        #[cfg(windows)]
        assert!(!shell::is_uri_protocol_registered("yex_nonexistent_proto_test"));
    }

    #[test]
    fn notepad_falls_back_to_windows_notepad_when_notepad_plus_plus_missing() {
        let cfg = IntegrationsConfig::default();
        let available = AvailableIntegrations::from_config(&cfg);
        assert!(available.notepad_plus_plus.is_none());
        #[cfg(windows)]
        assert!(
            available
                .effective_notepad()
                .is_some_and(|p| p.to_string_lossy().to_lowercase().ends_with("notepad.exe"))
        );
    }

    #[test]
    fn custom_integrations_match_targets_extensions_and_expand_placeholders_safely() {
        let custom = CustomIntegration {
            id: "1".to_owned(),
            name: "Lint Rust".to_owned(),
            executable: PathBuf::from(r"C:\Tools\tool.exe"),
            arguments: r#"--dir "{dir}" --name {name} --path {path}"#.to_owned(),
            target_kind: CustomTargetKind::FilesOnly,
            extensions: ".rs, toml".to_owned(),
            show_in_context_menu: true,
            show_in_palette: true,
        };

        assert!(custom_integration_matches(
            &custom,
            Path::new(r"E:\repo\main.rs"),
            false
        ));
        assert!(custom_integration_matches(
            &custom,
            Path::new(r"E:\repo\Cargo.TOML"),
            false
        ));
        assert!(!custom_integration_matches(
            &custom,
            Path::new(r"E:\repo\notes.txt"),
            false
        ));
        assert!(!custom_integration_matches(
            &custom,
            Path::new(r"E:\repo\src"),
            true
        ));

        let expanded = expand_custom_args(
            &custom.arguments,
            Path::new(r"\\?\E:\Mi Proyecto\main.rs"),
            false,
        );
        assert_eq!(
            expanded,
            vec![
                "--dir",
                r"E:\Mi Proyecto",
                "--name",
                "main.rs",
                "--path",
                r"E:\Mi Proyecto\main.rs",
            ]
        );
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
}
