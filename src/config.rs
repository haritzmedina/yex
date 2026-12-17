//! Configuración persistente en `%APPDATA%\yex\config.toml`.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::thread;

use serde::{Deserialize, Serialize};

use crate::i18n::LanguagePreference;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Details,
    List,
    SmallIcons,
    LargeIcons,
}

impl ViewMode {
    pub const ALL: [Self; 4] = [
        Self::Details,
        Self::List,
        Self::SmallIcons,
        Self::LargeIcons,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnSettings {
    pub size: bool,
    pub modified: bool,
    pub created: bool,
    pub kind: bool,
}

impl Default for ColumnSettings {
    fn default() -> Self {
        Self {
            size: true,
            modified: true,
            created: false,
            kind: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationEntry {
    pub enabled: bool,
    /// Ruta al ejecutable configurado manualmente o detectado automáticamente.
    pub path: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecentRetention {
    Day,
    #[default]
    Week,
    Month,
}

impl RecentRetention {
    pub const ALL: [Self; 3] = [Self::Day, Self::Week, Self::Month];

    pub const fn duration_secs(self) -> u64 {
        match self {
            Self::Day => 86_400,
            Self::Week => 7 * 86_400,
            Self::Month => 30 * 86_400,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiLaunchMode {
    #[default]
    Gui,
    Cli,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiToolKind {
    Claude,
    Codex,
    OpenCode,
    Antigravity,
}

impl AiToolKind {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::OpenCode, Self::Antigravity];

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity",
        }
    }

    pub const fn supports_gui(self) -> bool {
        !matches!(self, Self::Antigravity)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiToolConfig {
    pub enabled: bool,
    pub mode: AiLaunchMode,
    pub gui_path: PathBuf,
    pub cli_path: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiToolsConfig {
    pub claude: AiToolConfig,
    pub codex: AiToolConfig,
    pub opencode: AiToolConfig,
    pub antigravity: AiToolConfig,
}

impl AiToolsConfig {
    pub fn get(&self, kind: AiToolKind) -> &AiToolConfig {
        match kind {
            AiToolKind::Claude => &self.claude,
            AiToolKind::Codex => &self.codex,
            AiToolKind::OpenCode => &self.opencode,
            AiToolKind::Antigravity => &self.antigravity,
        }
    }

    pub fn get_mut(&mut self, kind: AiToolKind) -> &mut AiToolConfig {
        match kind {
            AiToolKind::Claude => &mut self.claude,
            AiToolKind::Codex => &mut self.codex,
            AiToolKind::OpenCode => &mut self.opencode,
            AiToolKind::Antigravity => &mut self.antigravity,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomTargetKind {
    FilesOnly,
    FoldersOnly,
    #[default]
    Both,
}

impl CustomTargetKind {
    pub const ALL: [Self; 3] = [Self::FilesOnly, Self::FoldersOnly, Self::Both];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomIntegration {
    pub id: String,
    pub name: String,
    pub executable: PathBuf,
    pub arguments: String,
    pub target_kind: CustomTargetKind,
    pub extensions: String,
    pub show_in_context_menu: bool,
    pub show_in_palette: bool,
}

impl Default for CustomIntegration {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            executable: PathBuf::new(),
            arguments: "{path}".to_owned(),
            target_kind: CustomTargetKind::Both,
            extensions: String::new(),
            show_in_context_menu: true,
            show_in_palette: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationsConfig {
    pub seven_zip: IntegrationEntry,
    pub notepad_plus_plus: IntegrationEntry,
    pub vlc: IntegrationEntry,
    pub windows_defender: IntegrationEntry,
    pub vscode: IntegrationEntry,
    /// El terminal de Windows no necesita ruta, pero puede desactivarse.
    pub terminal: bool,
    /// Usa Windows Terminal (`wt.exe`) si está instalado para CMD y PowerShell.
    pub use_windows_terminal: bool,
    /// Herramientas de IA configurables (GUI y/o CLI).
    pub ai_tools: AiToolsConfig,
    /// Integraciones personalizadas definidas por el usuario.
    pub custom: Vec<CustomIntegration>,
}

impl Default for IntegrationsConfig {
    fn default() -> Self {
        Self {
            seven_zip: IntegrationEntry::default(),
            notepad_plus_plus: IntegrationEntry::default(),
            vlc: IntegrationEntry::default(),
            windows_defender: IntegrationEntry::default(),
            vscode: IntegrationEntry::default(),
            terminal: true,
            use_windows_terminal: true,
            ai_tools: AiToolsConfig::default(),
            custom: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: ThemeMode,
    pub language: LanguagePreference,
    /// Carpetas fijadas manualmente o importadas desde Windows.
    pub favorites: Vec<PathBuf>,
    pub show_hidden: bool,
    pub show_system: bool,
    pub hide_known_extensions: bool,
    pub folders_first: bool,
    pub view_mode: ViewMode,
    pub columns: ColumnSettings,
    pub integrations: IntegrationsConfig,
    /// Enlaces de red guardados manualmente en la barra lateral.
    pub network_links: Vec<PathBuf>,
    /// Muestra velocidad, ETA y gráfica en el panel de transferencias.
    pub transfer_details: bool,
    /// Comprueba si hay actualizaciones al iniciar la aplicación.
    pub auto_check_updates: bool,
    /// Reabre las pestañas de la última sesión al iniciar sin argumentos.
    pub restore_session: bool,
    /// Carpetas de las pestañas abiertas al cerrar la última sesión.
    pub last_session_tabs: Vec<PathBuf>,
    /// Persiste el historial de recientes en `recent.json` entre sesiones.
    pub persist_recent: bool,
    /// Incluye rutas UNC y unidades de red (`DRIVE_REMOTE`) en el historial de recientes.
    pub persist_recent_network: bool,
    /// Retención del historial persistente de recientes.
    pub recent_retention: RecentRetention,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            language: LanguagePreference::System,
            favorites: Vec::new(),
            show_hidden: false,
            show_system: false,
            hide_known_extensions: false,
            folders_first: true,
            view_mode: ViewMode::Details,
            columns: ColumnSettings::default(),
            integrations: IntegrationsConfig::default(),
            network_links: Vec::new(),
            transfer_details: false,
            auto_check_updates: true,
            restore_session: false,
            last_session_tabs: Vec::new(),
            persist_recent: true,
            persist_recent_network: false,
            recent_retention: RecentRetention::Week,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };

        match toml::from_str(&text) {
            Ok(config) => config,
            Err(err) => {
                eprintln!(
                    "yex: no se pudo leer «{}»: {err}. Se usarán los valores por defecto.",
                    path.display()
                );
                Self::default()
            }
        }
    }

    /// Encola un guardado. Un único hilo escritor serializa todas las
    /// peticiones y reemplaza el archivo de forma atómica.
    pub fn save_async(&self) {
        let Some(sender) = writer_sender() else {
            return;
        };
        if let Err(err) = sender.send(ConfigWrite {
            config: self.clone(),
            done: None,
        }) {
            eprintln!("yex: el escritor de configuración no está disponible: {err}");
        }
    }

    /// Guarda al cerrar. La petición se encola detrás de los guardados
    /// pendientes y la UI espera a que el hilo escritor termine.
    pub fn save_blocking(&self) {
        let Some(sender) = writer_sender() else {
            return;
        };
        let (done_tx, done_rx) = mpsc::channel();
        if let Err(err) = sender.send(ConfigWrite {
            config: self.clone(),
            done: Some(done_tx),
        }) {
            eprintln!("yex: no se pudo encolar el guardado final: {err}");
            return;
        }
        if let Ok(Err(err)) = done_rx.recv() {
            eprintln!("yex: no se pudo guardar la configuración al cerrar: {err}");
        }
    }
}

struct ConfigWrite {
    config: Config,
    done: Option<Sender<Result<(), String>>>,
}

static CONFIG_WRITER: OnceLock<Option<Sender<ConfigWrite>>> = OnceLock::new();

fn writer_sender() -> Option<&'static Sender<ConfigWrite>> {
    CONFIG_WRITER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<ConfigWrite>();
            match thread::Builder::new()
                .name("yex-config-writer".to_owned())
                .spawn(move || {
                    while let Ok(request) = receiver.recv() {
                        let result = save_config(&request.config);
                        if let Some(done) = request.done {
                            let _ = done.send(result);
                        } else if let Err(err) = result {
                            eprintln!("yex: no se pudo guardar la configuración: {err}");
                        }
                    }
                }) {
                Ok(_) => Some(sender),
                Err(err) => {
                    eprintln!("yex: no se pudo iniciar el escritor de configuración: {err}");
                    None
                }
            }
        })
        .as_ref()
}

fn save_config(config: &Config) -> Result<(), String> {
    static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("no se pudo crear «{}»: {err}", parent.display()))?;
    }

    let text = toml::to_string_pretty(config)
        .map_err(|err| format!("no se pudo serializar la configuración: {err}"))?;
    write_atomic(&path, &text)
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let temp = path.with_file_name("config.toml.tmp");
    {
        let mut file = File::create(&temp)
            .map_err(|err| format!("no se pudo crear «{}»: {err}", temp.display()))?;
        file.write_all(text.as_bytes())
            .map_err(|err| format!("no se pudo escribir «{}»: {err}", temp.display()))?;
        file.sync_all()
            .map_err(|err| format!("no se pudo sincronizar «{}»: {err}", temp.display()))?;
    }

    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("no se pudo reemplazar «{}»: {err}", path.display()));
    }
    Ok(())
}

pub fn config_path() -> PathBuf {
    #[cfg(feature = "hidden-qa")]
    if let Some(path) = crate::hidden_qa::config_path() {
        return path;
    }
    let base = dirs::config_dir()
        .or_else(|| env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| {
            env::var_os("USERPROFILE")
                .map(|home| PathBuf::from(home).join("AppData").join("Roaming"))
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));

    base.join("yex").join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn config_path_is_absolute_and_outside_the_working_directory() {
        let path = config_path();
        assert!(path.is_absolute());
        assert!(path.ends_with(Path::new("yex").join("config.toml")));
    }

    #[test]
    fn atomic_write_replaces_the_target_and_removes_the_temp_file() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let directory = env::temp_dir().join(format!(
            "yex_config_atomic_test_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&directory).expect("crear temporal");
        let path = directory.join("config.toml");
        fs::write(&path, "anterior").expect("config inicial");

        write_atomic(&path, "nuevo").expect("escritura atómica");

        assert_eq!(fs::read_to_string(&path).expect("leer config"), "nuevo");
        assert!(!directory.join("config.toml.tmp").exists());
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn config_toml_roundtrip_with_windows_paths() {
        let config = Config {
            theme: ThemeMode::System,
            language: LanguagePreference::De,
            favorites: vec![
                PathBuf::from(r"C:\Users\demo\Descargas"),
                PathBuf::from(r"\\servidor\equipo\recurso"),
            ],
            show_hidden: true,
            show_system: false,
            hide_known_extensions: true,
            folders_first: false,
            view_mode: ViewMode::LargeIcons,
            columns: ColumnSettings {
                size: true,
                modified: false,
                created: true,
                kind: true,
            },
            integrations: IntegrationsConfig {
                seven_zip: IntegrationEntry {
                    enabled: true,
                    path: PathBuf::from(r"C:\Program Files\7-Zip\7zFM.exe"),
                },
                notepad_plus_plus: IntegrationEntry::default(),
                vlc: IntegrationEntry::default(),
                windows_defender: IntegrationEntry::default(),
                vscode: IntegrationEntry::default(),
                terminal: false,
                use_windows_terminal: false,
                ai_tools: AiToolsConfig {
                    claude: AiToolConfig {
                        enabled: true,
                        mode: AiLaunchMode::Cli,
                        gui_path: PathBuf::from(r"C:\Users\demo\Claude.exe"),
                        cli_path: PathBuf::from(r"C:\Users\demo\claude.cmd"),
                    },
                    ..AiToolsConfig::default()
                },
                custom: vec![CustomIntegration {
                    id: "custom-1".to_owned(),
                    name: "Mi Script".to_owned(),
                    executable: PathBuf::from(r"C:\Tools\run.exe"),
                    arguments: "--file {path}".to_owned(),
                    target_kind: CustomTargetKind::FilesOnly,
                    extensions: ".rs, .toml".to_owned(),
                    show_in_context_menu: true,
                    show_in_palette: true,
                }],
            },
            network_links: vec![PathBuf::from(r"\\servidor\recurso")],
            transfer_details: true,
            auto_check_updates: false,
            restore_session: true,
            last_session_tabs: vec![
                PathBuf::from(r"C:\Users\demo\Documentos"),
                PathBuf::from(r"D:\Proyectos"),
            ],
            persist_recent: false,
            persist_recent_network: true,
            recent_retention: RecentRetention::Month,
        };

        let text = toml::to_string_pretty(&config).expect("serializar configuración");
        let loaded: Config = toml::from_str(&text).expect("deserializar configuración");

        assert_eq!(loaded.theme, config.theme);
        assert_eq!(loaded.language, config.language);
        assert_eq!(loaded.favorites, config.favorites);
        assert!(loaded.show_hidden);
        assert!(!loaded.show_system);
        assert!(loaded.hide_known_extensions);
        assert!(!loaded.folders_first);
        assert!(!loaded.auto_check_updates);
        assert_eq!(loaded.view_mode, ViewMode::LargeIcons);
        assert!(loaded.columns.created);
        assert!(loaded.columns.kind);
        assert!(!loaded.columns.modified);
        assert!(loaded.integrations.seven_zip.enabled);
        assert_eq!(
            loaded.integrations.seven_zip.path,
            config.integrations.seven_zip.path
        );
        assert!(!loaded.integrations.terminal);
        assert_eq!(loaded.network_links, config.network_links);
        assert!(loaded.transfer_details);
        assert!(loaded.restore_session);
        assert_eq!(loaded.last_session_tabs, config.last_session_tabs);
    }
}
