//! Comprobación y aplicación de actualizaciones desde GitHub Releases.
//!
//! Todo el trabajo de red y disco se ejecuta en hilos de trabajo; la UI solo
//! recibe mensajes por canal.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use semver::Version;
use serde::Deserialize;
use ureq::tls::{TlsConfig, TlsProvider};

pub const GITHUB_REPO: &str = "haritzmedina/yex";
pub const GITHUB_URL: &str = "https://github.com/haritzmedina/yex";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/haritzmedina/yex/releases/latest";
const USER_AGENT: &str = "yex";
const UPDATE_ASSET_PORTABLE: &str = "yex.exe";
const UPDATE_ASSET_INSTALLER: &str = "yex-setup.exe";
const CHECKSUM_ASSET: &str = "SHA256SUMS.txt";
const MAX_RELEASE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: u64 = 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
const INNO_CLOSE_FALLBACK_DELAY: Duration = Duration::from_millis(1500);

/// Canal desde el que se ejecuta la instancia actual de yex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallKind {
    Msix,
    InnoSetup,
    Portable,
}

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub tag: String,
    pub version: Version,
    pub notes: String,
    pub download_url: String,
    pub asset_size: u64,
    pub checksum_url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Error(String),
}

#[derive(Debug)]
pub enum UpdateMessage {
    Checked {
        result: Result<Option<UpdateInfo>, String>,
        silent: bool,
    },
    DownloadFailed(String),
    InstallerStarted,
    CloseForUpdate,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Devuelve `true` si el proceso actual se ejecuta dentro de un paquete MSIX
/// (por ejemplo, instalado desde Microsoft Store).
pub fn is_packaged_msix() -> bool {
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(detect_packaged_msix)
}

#[cfg(windows)]
fn detect_packaged_msix() -> bool {
    const ERROR_SUCCESS: u32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentPackageFullName(
            package_full_name_length: *mut u32,
            package_full_name: *mut u16,
        ) -> u32;
    }

    let mut buffer = [0u16; 256];
    let mut len = buffer.len() as u32;
    let status = unsafe { GetCurrentPackageFullName(&mut len, buffer.as_mut_ptr()) };
    status == ERROR_SUCCESS || status == ERROR_INSUFFICIENT_BUFFER
}

#[cfg(not(windows))]
fn detect_packaged_msix() -> bool {
    false
}

/// Detecta si yex se está ejecutando desde MSIX, desde una instalación de
/// Inno Setup (presencia de `unins*.exe`) o de forma portable.
pub fn detect_install_kind() -> InstallKind {
    let packaged_msix = is_packaged_msix();
    if packaged_msix {
        return InstallKind::Msix;
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    match exe_dir {
        Some(dir) => detect_install_kind_in(false, &dir),
        None => InstallKind::Portable,
    }
}

fn detect_install_kind_in(packaged_msix: bool, dir: &Path) -> InstallKind {
    if packaged_msix {
        return InstallKind::Msix;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return InstallKind::Portable;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy().to_ascii_lowercase();
        if name.starts_with("unins") && name.ends_with(".exe") {
            return InstallKind::InnoSetup;
        }
    }
    InstallKind::Portable
}

fn update_asset_name(kind: InstallKind) -> Option<&'static str> {
    match kind {
        InstallKind::Msix => None,
        InstallKind::InnoSetup => Some(UPDATE_ASSET_INSTALLER),
        InstallKind::Portable => Some(UPDATE_ASSET_PORTABLE),
    }
}

/// Comprueba en segundo plano si hay una versión más nueva.
pub fn spawn_check(ctx: eframe::egui::Context, tx: Sender<UpdateMessage>, silent: bool) {
    if is_packaged_msix() {
        return;
    }
    thread::spawn(move || {
        let result = check_for_updates();
        let _ = tx.send(UpdateMessage::Checked { result, silent });
        ctx.request_repaint();
    });
}

/// Descarga y aplica la actualización. Si termina bien, relanza el proceso o
/// lanza el instalador de Inno Setup y solicita el cierre de la instancia actual.
pub fn spawn_download(ctx: eframe::egui::Context, tx: Sender<UpdateMessage>, info: UpdateInfo) {
    if is_packaged_msix() {
        return;
    }
    thread::spawn(move || {
        if let Err(error) = download_and_apply_update(&info, &ctx, &tx) {
            let _ = tx.send(UpdateMessage::DownloadFailed(error));
            ctx.request_repaint();
        }
    });
}

pub fn parse_release_version(tag: &str) -> Result<Version, String> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    Version::parse(trimmed).map_err(|err| format!("Versión de release no válida «{tag}»: {err}"))
}

fn check_for_updates() -> Result<Option<UpdateInfo>, String> {
    let install_kind = detect_install_kind();
    let Some(asset_name) = update_asset_name(install_kind) else {
        return Ok(None);
    };
    let agent = agent(Duration::from_secs(20));
    let mut response = agent
        .get(LATEST_RELEASE_URL)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|err| format!("No se pudo consultar GitHub: {err}"))?;

    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_RELEASE_BYTES)
        .read_to_string()
        .map_err(|err| format!("No se pudo leer la respuesta de GitHub: {err}"))?;
    let release: GithubRelease = serde_json::from_str(&body)
        .map_err(|err| format!("Respuesta de GitHub no válida: {err}"))?;

    let remote = parse_release_version(&release.tag_name)?;
    let current =
        Version::parse(CURRENT_VERSION).map_err(|err| format!("Versión local no válida: {err}"))?;
    if remote <= current {
        return Ok(None);
    }

    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| {
            format!(
                "La release {} no incluye el archivo {asset_name}.",
                release.tag_name
            )
        })?;
    let checksum_url = release
        .assets
        .iter()
        .find(|asset| asset.name == CHECKSUM_ASSET)
        .map(|asset| asset.browser_download_url.clone());

    Ok(Some(UpdateInfo {
        tag: release.tag_name,
        version: remote,
        notes: release.body.unwrap_or_default(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        checksum_url,
    }))
}

fn download_and_apply_update(
    info: &UpdateInfo,
    ctx: &eframe::egui::Context,
    tx: &Sender<UpdateMessage>,
) -> Result<(), String> {
    let install_kind = detect_install_kind();
    let Some(asset_name) = update_asset_name(install_kind) else {
        return Err("Actualizaciones gestionadas automáticamente por Microsoft Store".to_owned());
    };
    let download_url = &info.download_url;
    let prefix = format!("https://github.com/{GITHUB_REPO}/releases/download/");
    if !download_url.starts_with(&prefix) {
        return Err("La URL de descarga no pertenece a las releases del repositorio.".to_owned());
    }

    let agent = agent(Duration::from_secs(240));
    let bytes = download_bytes(&agent, download_url, MAX_DOWNLOAD_BYTES)
        .map_err(|err| format!("No se pudo descargar la actualización: {err}"))?;

    if bytes.is_empty() {
        return Err("La actualización descargada está vacía.".to_owned());
    }
    if info.asset_size > 0 && bytes.len() as u64 != info.asset_size {
        return Err(format!(
            "El tamaño descargado ({} bytes) no coincide con el de la release ({} bytes).",
            bytes.len(),
            info.asset_size
        ));
    }
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return Err("El archivo descargado no es un ejecutable PE válido.".to_owned());
    }

    if let Some(checksum_url) = &info.checksum_url {
        if !checksum_url.starts_with(&prefix) {
            return Err(
                "La URL de SHA256SUMS.txt no pertenece a las releases del repositorio.".to_owned(),
            );
        }
        let checksum_text = download_bytes(&agent, checksum_url, MAX_CHECKSUM_BYTES)
            .and_then(|bytes| {
                String::from_utf8(bytes)
                    .map_err(|err| format!("SHA256SUMS.txt no es UTF-8 válido: {err}"))
            })
            .map_err(|err| format!("No se pudo descargar SHA256SUMS.txt: {err}"))?;
        verify_sha256_checksum(asset_name, &bytes, &checksum_text)?;
    }

    match install_kind {
        InstallKind::Portable => apply_portable_update(&bytes)?,
        InstallKind::InnoSetup => {
            launch_inno_setup_update(info, &bytes)?;
            let _ = tx.send(UpdateMessage::InstallerStarted);
            ctx.request_repaint();
            // Inno Setup con /CLOSEAPPLICATIONS usa Restart Manager para solicitar
            // el cierre limpio de yex y /RESTARTAPPLICATIONS lo relanza al terminar.
            // Si por algún motivo sigue vivo, forzamos el cierre limpio desde la UI.
            thread::sleep(INNO_CLOSE_FALLBACK_DELAY);
            let _ = tx.send(UpdateMessage::CloseForUpdate);
            ctx.request_repaint();
        }
        InstallKind::Msix => unreachable!("MSIX está bloqueado al inicio"),
    }
    Ok(())
}

fn download_bytes(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|err| format!("{err}"))?;
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|err| format!("{err}"))
}

fn apply_portable_update(bytes: &[u8]) -> Result<(), String> {
    let temp_path = std::env::temp_dir().join(format!("yex-update-{}.exe", std::process::id()));
    fs::write(&temp_path, bytes)
        .map_err(|err| format!("No se pudo guardar la actualización: {err}"))?;

    if let Err(error) = self_replace::self_replace(&temp_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("No se pudo reemplazar el ejecutable: {error}"));
    }
    let _ = fs::remove_file(&temp_path);

    let exe = std::env::current_exe()
        .map_err(|err| format!("No se pudo localizar el ejecutable actual: {err}"))?;
    Command::new(exe)
        .spawn()
        .map_err(|err| format!("No se pudo reiniciar yex: {err}"))?;

    // La nueva instancia ya está en marcha; cerramos la anterior.
    std::process::exit(0);
}

fn launch_inno_setup_update(info: &UpdateInfo, bytes: &[u8]) -> Result<(), String> {
    let setup_path = std::env::temp_dir().join(format!("yex-update-{}-setup.exe", info.version));
    fs::write(&setup_path, bytes)
        .map_err(|err| format!("No se pudo guardar el instalador: {err}"))?;

    let mut command = Command::new(&setup_path);
    command.args(["/SILENT", "/CLOSEAPPLICATIONS", "/RESTARTAPPLICATIONS"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().map_err(|err| {
        let _ = fs::remove_file(&setup_path);
        format!("No se pudo iniciar el instalador de yex: {err}")
    })?;
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn parse_sha256sums(content: &str) -> Result<HashMap<String, String>, String> {
    let mut sums = HashMap::new();
    for (index, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(hash) = parts.next() else {
            continue;
        };
        let rest = parts.next().unwrap_or("").trim_start();
        let name = rest.strip_prefix('*').unwrap_or(rest).trim();
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!(
                "La línea {} de SHA256SUMS.txt no contiene un hash SHA-256 válido.",
                index + 1
            ));
        }
        if name.is_empty() {
            return Err(format!(
                "La línea {} de SHA256SUMS.txt no indica ningún archivo.",
                index + 1
            ));
        }
        let file_name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_owned();
        sums.insert(file_name, hash.to_ascii_lowercase());
    }
    Ok(sums)
}

fn expected_sha256_for_asset(content: &str, asset_name: &str) -> Result<String, String> {
    let sums = parse_sha256sums(content)?;
    sums.into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(asset_name))
        .map(|(_, hash)| hash)
        .ok_or_else(|| format!("SHA256SUMS.txt no contiene el hash de {asset_name}."))
}

fn verify_sha256_checksum(
    asset_name: &str,
    bytes: &[u8],
    sums_content: &str,
) -> Result<(), String> {
    let expected = expected_sha256_for_asset(sums_content, asset_name)?;
    let actual = sha256_hex(bytes);
    if actual != expected {
        return Err(format!(
            "La verificación SHA-256 de {asset_name} falló: se esperaba {expected} y se obtuvo {actual}."
        ));
    }
    Ok(())
}

fn agent(timeout: Duration) -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .build();
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .build();
    ureq::Agent::new_with_config(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "yex-updater-test-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("crear directorio temporal");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn release_versions_accept_optional_v_prefix() {
        assert_eq!(
            parse_release_version("v0.9.0").unwrap(),
            Version::new(0, 9, 0)
        );
        assert_eq!(
            parse_release_version("0.9.1").unwrap(),
            Version::new(0, 9, 1)
        );
        assert!(parse_release_version("release-latest").is_err());
    }

    #[test]
    fn newer_versions_compare_correctly() {
        let current = Version::parse(CURRENT_VERSION).expect("versión local");
        assert!(Version::new(999, 0, 0) > current);
        assert!(Version::new(0, 0, 1) <= current);
    }

    #[test]
    fn unpackaged_test_runner_is_not_msix() {
        assert!(!is_packaged_msix());
    }

    #[test]
    fn detect_install_kind_without_uninstaller_is_portable() {
        let dir = TempDir::new("portable");
        fs::write(dir.path.join("yex.exe"), b"MZ").unwrap();
        assert_eq!(
            detect_install_kind_in(false, &dir.path),
            InstallKind::Portable
        );
    }

    #[test]
    fn detect_install_kind_with_unins_is_inno_setup() {
        let dir = TempDir::new("inno");
        fs::write(dir.path.join("yex.exe"), b"MZ").unwrap();
        fs::write(dir.path.join("unins000.exe"), b"MZ").unwrap();
        assert_eq!(
            detect_install_kind_in(false, &dir.path),
            InstallKind::InnoSetup
        );
    }

    #[test]
    fn detect_install_kind_with_other_unins_is_inno_setup() {
        let dir = TempDir::new("inno-alt");
        fs::write(dir.path.join("unins001.exe"), b"MZ").unwrap();
        assert_eq!(
            detect_install_kind_in(false, &dir.path),
            InstallKind::InnoSetup
        );
    }

    #[test]
    fn packaged_msix_takes_precedence_over_uninstaller() {
        let dir = TempDir::new("msix");
        fs::write(dir.path.join("unins000.exe"), b"MZ").unwrap();
        assert_eq!(detect_install_kind_in(true, &dir.path), InstallKind::Msix);
    }

    #[test]
    fn asset_name_matches_install_kind() {
        assert_eq!(update_asset_name(InstallKind::Portable), Some("yex.exe"));
        assert_eq!(
            update_asset_name(InstallKind::InnoSetup),
            Some("yex-setup.exe")
        );
        assert_eq!(update_asset_name(InstallKind::Msix), None);
    }

    #[test]
    fn sha256_checksum_parses_and_verifies() {
        // SHA-256 de "abc".
        let sums = concat!(
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD  yex.exe\n",
            "0000000000000000000000000000000000000000000000000000000000000000 *yex-setup.exe\n",
        );
        assert!(verify_sha256_checksum("yex.exe", b"abc", sums).is_ok());

        let parsed = parse_sha256sums(sums).unwrap();
        assert_eq!(parsed.get("yex-setup.exe").unwrap(), &"0".repeat(64));
    }

    #[test]
    fn sha256_checksum_rejects_mismatch_with_clear_error() {
        let sums =
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  yex.exe\n";
        let error = verify_sha256_checksum("yex.exe", b"otro", sums).unwrap_err();
        assert!(error.contains("SHA-256"), "error inesperado: {error}");
        assert!(error.contains("yex.exe"), "error inesperado: {error}");
    }

    #[test]
    fn sha256_checksum_requires_target_asset_entry() {
        let sums = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  yex.exe\n";
        assert!(verify_sha256_checksum("yex-setup.exe", b"abc", sums).is_err());
    }

    #[test]
    fn sha256_checksum_rejects_malformed_lines() {
        assert!(parse_sha256sums("no-es-un-hash  yex.exe\n").is_err());
        assert!(
            parse_sha256sums("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n")
                .is_err()
        );
    }

    #[test]
    #[ignore = "consulta real a GitHub; ejecutar manualmente"]
    fn github_release_check_smoke() {
        let started = std::time::Instant::now();
        let result = check_for_updates();
        println!("resultado en {:?}: {result:?}", started.elapsed());
    }
}
