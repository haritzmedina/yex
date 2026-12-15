//! Carga asíncrona de previsualizaciones de archivos.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::SystemTime;

use eframe::egui;

use crate::util::format_size;

const TEXT_LIMIT: usize = 64 * 1024;
const IMAGE_FILE_LIMIT: u64 = 64 * 1024 * 1024;
const IMAGE_MAX_DIMENSION: u32 = 1600;

#[derive(Debug)]
pub enum PreviewMessage {
    Loaded {
        request_id: u64,
        path: PathBuf,
        result: Result<PreviewData, String>,
    },
}

#[derive(Debug)]
pub struct PreviewData {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub is_dir: bool,
    pub content: PreviewContent,
}

#[derive(Debug)]
pub enum PreviewContent {
    Text { text: String, truncated: bool },
    Image(PreviewImage),
    Metadata,
}

#[derive(Debug)]
pub struct PreviewImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Carga la previsualización en un hilo de trabajo. Decodificar imágenes y leer
/// archivos de texto nunca se hace en el hilo de la UI.
pub fn spawn_preview(
    ctx: egui::Context,
    tx: Sender<PreviewMessage>,
    request_id: u64,
    path: PathBuf,
) {
    thread::spawn(move || {
        let result = load_preview(&path);
        let _ = tx.send(PreviewMessage::Loaded {
            request_id,
            path,
            result,
        });
        ctx.request_repaint();
    });
}

fn load_preview(path: &Path) -> Result<PreviewData, String> {
    let metadata =
        fs::metadata(path).map_err(|err| format!("No se pudo leer «{}»: {err}", path.display()))?;
    let is_dir = metadata.is_dir();
    let mut data = PreviewData {
        path: path.to_path_buf(),
        size: if is_dir { 0 } else { metadata.len() },
        modified: metadata.modified().ok(),
        is_dir,
        content: PreviewContent::Metadata,
    };

    if is_dir {
        return Ok(data);
    }

    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if is_image_extension(&extension) {
        if metadata.len() > IMAGE_FILE_LIMIT {
            return Err(format!(
                "La imagen es demasiado grande para previsualizarla ({}).",
                format_size(metadata.len())
            ));
        }
        data.content = load_image(path)?;
        return Ok(data);
    }

    let text_extension = is_text_extension(&extension);
    if is_binary_extension(&extension) {
        return Ok(data);
    }

    let (bytes, truncated) = read_prefix(path, TEXT_LIMIT)?;
    let looks_binary = bytes.iter().take(8192).any(|byte| *byte == 0);

    if text_extension || !looks_binary {
        data.content = PreviewContent::Text {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            truncated,
        };
    }

    Ok(data)
}

fn load_image(path: &Path) -> Result<PreviewContent, String> {
    let image =
        image::open(path).map_err(|err| format!("No se pudo decodificar la imagen: {err}"))?;
    Ok(finalize_preview_image(image))
}

pub(crate) fn decode_image_bytes(bytes: &[u8]) -> Result<PreviewContent, String> {
    let image = image::load_from_memory(bytes)
        .map_err(|err| format!("No se pudo decodificar la imagen: {err}"))?;
    Ok(finalize_preview_image(image))
}

fn finalize_preview_image(image: image::DynamicImage) -> PreviewContent {
    let image = if image.width() > IMAGE_MAX_DIMENSION || image.height() > IMAGE_MAX_DIMENSION {
        image.thumbnail(IMAGE_MAX_DIMENSION, IMAGE_MAX_DIMENSION)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();

    PreviewContent::Image(PreviewImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

fn read_prefix(path: &Path, limit: usize) -> Result<(Vec<u8>, bool), String> {
    let mut file =
        File::open(path).map_err(|err| format!("No se pudo abrir «{}»: {err}", path.display()))?;
    let mut bytes = Vec::with_capacity(limit.min(8192));
    file.by_ref()
        .take(limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("No se pudo leer «{}»: {err}", path.display()))?;

    let metadata = file
        .metadata()
        .map_err(|err| format!("No se pudo leer «{}»: {err}", path.display()))?;
    let truncated = metadata.len() > bytes.len() as u64;

    Ok((bytes, truncated))
}

pub(crate) fn is_image_extension(extension: &str) -> bool {
    matches!(extension, "png" | "jpg" | "jpeg" | "webp")
}

pub(crate) fn is_text_extension(extension: &str) -> bool {
    matches!(
        extension,
        "txt"
            | "text"
            | "md"
            | "markdown"
            | "json"
            | "jsonc"
            | "toml"
            | "yaml"
            | "yml"
            | "xml"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "rs"
            | "py"
            | "rb"
            | "go"
            | "php"
            | "java"
            | "kt"
            | "kts"
            | "cs"
            | "c"
            | "h"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hxx"
            | "swift"
            | "lua"
            | "sql"
            | "sh"
            | "bash"
            | "zsh"
            | "bat"
            | "cmd"
            | "ps1"
            | "psm1"
            | "ini"
            | "cfg"
            | "conf"
            | "log"
            | "csv"
            | "tsv"
            | "env"
            | "gitignore"
            | "dockerignore"
            | "editorconfig"
            | "lock"
            | "nix"
            | "zig"
    )
}

pub(crate) fn is_binary_extension(extension: &str) -> bool {
    matches!(
        extension,
        "exe"
            | "dll"
            | "sys"
            | "msi"
            | "lib"
            | "obj"
            | "o"
            | "a"
            | "so"
            | "dylib"
            | "zip"
            | "rar"
            | "7z"
            | "tar"
            | "gz"
            | "bz2"
            | "xz"
            | "iso"
            | "pdf"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "mp3"
            | "wav"
            | "flac"
            | "ogg"
            | "m4a"
            | "aac"
            | "wma"
            | "mp4"
            | "mkv"
            | "avi"
            | "mov"
            | "webm"
            | "wmv"
            | "ico"
            | "ttf"
            | "otf"
            | "woff"
            | "woff2"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "yex_preview_test_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&path).expect("crear temporal");
        path
    }

    #[test]
    fn reads_only_the_first_64_kib_of_text() {
        let root = temp_dir("text");
        let path = root.join("grande.txt");
        let content = vec![b'a'; TEXT_LIMIT + 4096];
        fs::write(&path, &content).expect("crear archivo");

        let preview = load_preview(&path).expect("cargar texto");
        match preview.content {
            PreviewContent::Text { text, truncated } => {
                assert!(truncated);
                assert_eq!(text.len(), TEXT_LIMIT);
            }
            _ => panic!("se esperaba texto"),
        }

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn directories_and_binary_files_use_metadata() {
        let root = temp_dir("metadata");
        let binary = root.join("dato.bin");
        fs::write(&binary, [0u8, 1, 2, 3]).expect("binario");

        let directory = load_preview(&root).expect("carpeta");
        assert!(directory.is_dir);
        assert!(matches!(directory.content, PreviewContent::Metadata));

        let file = load_preview(&binary).expect("binario");
        assert!(matches!(file.content, PreviewContent::Metadata));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn small_images_are_not_upscaled() {
        let root = temp_dir("image");
        let path = root.join("pixel.png");
        let image = image::RgbaImage::from_pixel(4, 2, image::Rgba([220, 40, 40, 255]));
        image.save(&path).expect("guardar png");

        let preview = load_preview(&path).expect("cargar imagen");
        match preview.content {
            PreviewContent::Image(image) => {
                assert_eq!((image.width, image.height), (4, 2));
                assert_eq!(image.rgba.len(), 4 * 2 * 4);
            }
            _ => panic!("se esperaba una imagen"),
        }

        fs::remove_dir_all(root).ok();
    }
}
