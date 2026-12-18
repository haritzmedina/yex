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
    #[serde(alias = "extra_large_icons")]
    GiantIcons,
}

impl ViewMode {
    pub const ALL: [Self; 5] = [
        Self::Details,
        Self::List,
        Self::SmallIcons,
        Self::LargeIcons,
        Self::GiantIcons,
    ];

    /// Sube un nivel en la escala ordenada de vistas (`Detalles` → `Iconos gigantes`).
    pub const fn zoom_in(self) -> Self {
        match self {
            Self::Details => Self::List,
            Self::List => Self::SmallIcons,
            Self::SmallIcons => Self::LargeIcons,
            Self::LargeIcons | Self::GiantIcons => Self::GiantIcons,
        }
    }

    /// Baja un nivel en la escala ordenada de vistas (`Iconos gigantes` → `Detalles`).
    pub const fn zoom_out(self) -> Self {
        match self {
            Self::Details | Self::List => Self::Details,
            Self::SmallIcons => Self::List,
            Self::LargeIcons => Self::SmallIcons,
            Self::GiantIcons => Self::LargeIcons,
        }
    }

    /// Dimensión máxima de miniatura solicitada al worker para este modo de vista.
    pub const fn thumbnail_size(self) -> Option<u32> {
        match self {
            Self::Details | Self::List => None,
            Self::SmallIcons => Some(96),
            Self::LargeIcons => Some(160),
            Self::GiantIcons => Some(256),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnWidths {
    pub name: f32,
    pub size: f32,
    pub modified: f32,
    pub created: f32,
    pub kind: f32,
}

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            name: 340.0,
            size: 110.0,
            modified: 190.0,
            created: 190.0,
            kind: 130.0,
        }
    }
}

impl ColumnWidths {
    pub const MIN_NAME: f32 = 120.0;
    pub const MAX_NAME: f32 = 960.0;
    pub const MIN_SIZE: f32 = 70.0;
    pub const MAX_SIZE: f32 = 260.0;
    pub const MIN_DATE: f32 = 110.0;
    pub const MAX_DATE: f32 = 340.0;
    pub const MIN_KIND: f32 = 80.0;
    pub const MAX_KIND: f32 = 320.0;

    pub fn clamped(self) -> Self {
        Self {
            name: self.name.clamp(Self::MIN_NAME, Self::MAX_NAME),
            size: self.size.clamp(Self::MIN_SIZE, Self::MAX_SIZE),
            modified: self.modified.clamp(Self::MIN_DATE, Self::MAX_DATE),
            created: self.created.clamp(Self::MIN_DATE, Self::MAX_DATE),
            kind: self.kind.clamp(Self::MIN_KIND, Self::MAX_KIND),
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickAccessItem {
    Home,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    RecycleBin,
}

impl QuickAccessItem {
    pub const ALL: [Self; 8] = [
        Self::Home,
        Self::Desktop,
        Self::Downloads,
        Self::Documents,
        Self::Pictures,
        Self::Music,
        Self::Videos,
        Self::RecycleBin,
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
#[serde(rename_all = "snake_case")]
pub enum CustomIntegrationKind {
    #[default]
    Executable,
    Terminal,
    Uri,
}

impl CustomIntegrationKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Executable => "Executable",
            Self::Terminal => "Terminal",
            Self::Uri => "URI",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomTarget {
    File,
    Folder,
    Background,
    FolderOrBackground,
    #[default]
    Both,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomIntegration {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub group: Option<String>,
    pub kind: CustomIntegrationKind,
    pub command: String,
    pub args: Vec<String>,
    pub target: CustomTarget,
    pub allow_multiple: bool,
    pub extensions: Vec<String>,
    #[serde(default = "default_true")]
    pub show_in_context_menu: bool,
    #[serde(default = "default_true")]
    pub show_in_palette: bool,
}

impl Default for CustomIntegration {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            group: None,
            kind: CustomIntegrationKind::Executable,
            command: String::new(),
            args: Vec::new(),
            target: CustomTarget::Both,
            allow_multiple: false,
            extensions: Vec::new(),
            show_in_context_menu: true,
            show_in_palette: true,
        }
    }
}

/// Deserializa `[[custom_integrations]]` de forma tolerante: si una entrada está
/// mal formada, se registra un aviso y se omite sin romper el arranque de `yex`.
fn deserialize_custom_integrations<'de, D>(
    deserializer: D,
) -> Result<Vec<CustomIntegration>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw_items: Vec<toml::Value> = Vec::deserialize(deserializer)?;
    let mut valid = Vec::with_capacity(raw_items.len());
    for (idx, item) in raw_items.into_iter().enumerate() {
        match item.try_into::<CustomIntegration>() {
            Ok(entry) if !entry.name.trim().is_empty() && !entry.command.trim().is_empty() => {
                valid.push(entry);
            }
            Ok(_) => {
                eprintln!(
                    "yex: custom_integrations[{idx}] ignorada por tener `name` o `command` vacío."
                );
            }
            Err(err) => {
                eprintln!("yex: custom_integrations[{idx}] mal formada e ignorada: {err}");
            }
        }
    }
    Ok(valid)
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
    pub column_widths: ColumnWidths,
    pub hidden_quick_access: Vec<QuickAccessItem>,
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
    /// Integraciones personalizadas declarativas (`[[custom_integrations]]`).
    #[serde(default, deserialize_with = "deserialize_custom_integrations")]
    pub custom_integrations: Vec<CustomIntegration>,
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
            column_widths: ColumnWidths::default(),
            hidden_quick_access: Vec::new(),
            integrations: IntegrationsConfig::default(),
            network_links: Vec::new(),
            transfer_details: false,
            auto_check_updates: true,
            restore_session: false,
            last_session_tabs: Vec::new(),
            persist_recent: true,
            persist_recent_network: false,
            recent_retention: RecentRetention::Week,
            custom_integrations: Vec::new(),
        }
    }
}

impl Config {
    pub fn is_quick_access_visible(&self, item: QuickAccessItem) -> bool {
        !self.hidden_quick_access.contains(&item)
    }

    #[cfg(test)]
    pub fn set_quick_access_visible(&mut self, item: QuickAccessItem, visible: bool) {
        if visible {
            self.hidden_quick_access.retain(|candidate| *candidate != item);
        } else if !self.hidden_quick_access.contains(&item) {
            self.hidden_quick_access.push(item);
        }
    }

    pub fn all_quick_access_hidden(&self) -> bool {
        QuickAccessItem::ALL
            .iter()
            .all(|item| self.hidden_quick_access.contains(item))
    }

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
            column_widths: ColumnWidths {
                name: 420.0,
                size: 130.0,
                modified: 210.0,
                created: 185.0,
                kind: 145.0,
            },
            hidden_quick_access: vec![QuickAccessItem::Music, QuickAccessItem::RecycleBin],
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
            custom_integrations: vec![
                CustomIntegration {
                    name: "Mi Script".to_owned(),
                    enabled: true,
                    group: Some("Herramientas".to_owned()),
                    kind: CustomIntegrationKind::Executable,
                    command: r"C:\Tools\run.exe".to_owned(),
                    args: vec!["--file".to_owned(), "{path}".to_owned()],
                    target: CustomTarget::File,
                    allow_multiple: false,
                    extensions: vec!["rs".to_owned(), "toml".to_owned()],
                    show_in_context_menu: true,
                    show_in_palette: true,
                },
                CustomIntegration {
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
                },
            ],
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
        assert_eq!(loaded.custom_integrations, config.custom_integrations);
    }

    #[test]
    fn custom_integrations_deserialization_uses_defaults_and_skips_malformed_entries() {
        let toml_text = r#"
[[custom_integrations]]
name = "Claude Code"
group = "Abrir con IA"
kind = "terminal"
command = "claude"
target = "folder_or_background"

[[custom_integrations]]
name = "Malformada"
kind = "tipo_invalido"
command = "foo"

[[custom_integrations]]
name = ""
command = "sin_nombre"

[[custom_integrations]]
name = "Abrir URI"
kind = "uri"
command = "claude://code/new?folder={path_url}"
"#;

        let loaded: Config = toml::from_str(toml_text).expect("deserializar tolerante");
        assert_eq!(loaded.custom_integrations.len(), 2);

        let first = &loaded.custom_integrations[0];
        assert_eq!(first.name, "Claude Code");
        assert!(first.enabled);
        assert_eq!(first.group.as_deref(), Some("Abrir con IA"));
        assert_eq!(first.kind, CustomIntegrationKind::Terminal);
        assert_eq!(first.target, CustomTarget::FolderOrBackground);
        assert!(!first.allow_multiple);
        assert!(first.show_in_context_menu);
        assert!(first.show_in_palette);

        let second = &loaded.custom_integrations[1];
        assert_eq!(second.name, "Abrir URI");
        assert_eq!(second.kind, CustomIntegrationKind::Uri);
        assert_eq!(second.target, CustomTarget::Both);
    }

    #[test]
    fn view_mode_migration_and_zoom_progression_cover_all_five_modes() {
        for (raw, expected) in [
            ("details", ViewMode::Details),
            ("list", ViewMode::List),
            ("small_icons", ViewMode::SmallIcons),
            ("large_icons", ViewMode::LargeIcons),
            ("giant_icons", ViewMode::GiantIcons),
            ("extra_large_icons", ViewMode::GiantIcons),
        ] {
            let cfg: Config =
                toml::from_str(&format!("view_mode = \"{raw}\"")).expect("deserializar view_mode");
            assert_eq!(cfg.view_mode, expected);
        }

        let mut mode = ViewMode::Details;
        let expected_up = [
            ViewMode::List,
            ViewMode::SmallIcons,
            ViewMode::LargeIcons,
            ViewMode::GiantIcons,
            ViewMode::GiantIcons,
        ];
        for target in expected_up {
            mode = mode.zoom_in();
            assert_eq!(mode, target);
        }

        let expected_down = [
            ViewMode::LargeIcons,
            ViewMode::SmallIcons,
            ViewMode::List,
            ViewMode::Details,
            ViewMode::Details,
        ];
        for target in expected_down {
            mode = mode.zoom_out();
            assert_eq!(mode, target);
        }
    }

    #[test]
    fn column_widths_persist_clamp_and_reset() {
        let mut widths = ColumnWidths {
            name: 40.0,
            size: 500.0,
            modified: 205.0,
            created: 190.0,
            kind: 10.0,
        }
        .clamped();
        assert_eq!(widths.name, ColumnWidths::MIN_NAME);
        assert_eq!(widths.size, ColumnWidths::MAX_SIZE);
        assert_eq!(widths.modified, 205.0);
        assert_eq!(widths.kind, ColumnWidths::MIN_KIND);

        widths.reset();
        assert_eq!(widths, ColumnWidths::default());
    }

    #[test]
    fn hidden_quick_access_toggles_and_detects_all_hidden() {
        let mut cfg = Config::default();
        assert!(!cfg.all_quick_access_hidden());
        for item in QuickAccessItem::ALL {
            assert!(cfg.is_quick_access_visible(item));
            cfg.set_quick_access_visible(item, false);
            assert!(!cfg.is_quick_access_visible(item));
        }
        assert!(cfg.all_quick_access_hidden());

        cfg.set_quick_access_visible(QuickAccessItem::Downloads, true);
        assert!(!cfg.all_quick_access_hidden());
        assert!(cfg.is_quick_access_visible(QuickAccessItem::Downloads));
    }
}
