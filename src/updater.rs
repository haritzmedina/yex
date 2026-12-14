//! Comprobación y aplicación de actualizaciones desde GitHub Releases.
//!
//! Todo el trabajo de red y disco se ejecuta en hilos de trabajo; la UI solo
//! recibe mensajes por canal.

use std::fs;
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
const UPDATE_ASSET: &str = "yex.exe";
const MAX_RELEASE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub tag: String,
    pub version: Version,
    pub notes: String,
    pub download_url: String,
    pub asset_size: u64,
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

/// Descarga y aplica la actualización. Si termina bien, relanza el proceso y
/// cierra la instancia actual.
pub fn spawn_download(
    ctx: eframe::egui::Context,
    tx: Sender<UpdateMessage>,
    url: String,
    expected_size: u64,
) {
    if is_packaged_msix() {
        return;
    }
    thread::spawn(move || {
        if let Err(error) = download_and_apply_update(&url, expected_size) {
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
    if is_packaged_msix() {
        return Ok(None);
    }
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
        .find(|asset| asset.name == UPDATE_ASSET)
        .ok_or_else(|| {
            format!(
                "La release {} no incluye el archivo {UPDATE_ASSET}.",
                release.tag_name
            )
        })?;

    Ok(Some(UpdateInfo {
        tag: release.tag_name,
        version: remote,
        notes: release.body.unwrap_or_default(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
    }))
}

fn download_and_apply_update(download_url: &str, expected_size: u64) -> Result<(), String> {
    if is_packaged_msix() {
        return Err("Actualizaciones gestionadas automáticamente por Microsoft Store".to_owned());
    }
    let prefix = format!("https://github.com/{GITHUB_REPO}/releases/download/");
    if !download_url.starts_with(&prefix) {
        return Err("La URL de descarga no pertenece a las releases del repositorio.".to_owned());
    }

    let agent = agent(Duration::from_secs(240));
    let mut response = agent
        .get(download_url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|err| format!("No se pudo descargar la actualización: {err}"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .read_to_vec()
        .map_err(|err| format!("No se pudo leer la actualización: {err}"))?;

    if bytes.is_empty() {
        return Err("La actualización descargada está vacía.".to_owned());
    }
    if expected_size > 0 && bytes.len() as u64 != expected_size {
        return Err(format!(
            "El tamaño descargado ({} bytes) no coincide con el de la release ({} bytes).",
            bytes.len(),
            expected_size
        ));
    }
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return Err("El archivo descargado no es un ejecutable PE válido.".to_owned());
    }

    let temp_path = std::env::temp_dir().join(format!("yex-update-{}.exe", std::process::id()));
    fs::write(&temp_path, &bytes)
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
    #[ignore = "consulta real a GitHub; ejecutar manualmente"]
    fn github_release_check_smoke() {
        let started = std::time::Instant::now();
        let result = check_for_updates();
        println!("resultado en {:?}: {result:?}", started.elapsed());
    }
}
