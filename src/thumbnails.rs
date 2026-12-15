//! Miniaturas de imágenes para la vista de iconos grandes.
//!
//! La decodificación ocurre en hilos de trabajo y el resultado se sube como
//! textura en el hilo de la UI. La caché es una LRU acotada para que abrir
//! carpetas grandes no haga crecer la memoria indefinidamente.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::file_icons::FileIconCache;
use crate::network;

pub const MAX_THUMBNAILS: usize = 200;

const MAX_IN_FLIGHT: usize = 4;
const MAX_IN_FLIGHT_UNC: usize = 1;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILE_BYTES_UNC: u64 = 8 * 1024 * 1024;
const THUMBNAIL_MAX_DIMENSION: u32 = 160;

#[derive(Debug)]
pub enum ThumbnailMessage {
    Loaded {
        path: PathBuf,
        result: Result<ThumbnailData, String>,
    },
}

#[derive(Debug)]
pub struct ThumbnailData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

enum CacheEntry {
    Ready(TextureHandle),
    Failed,
}

pub struct ThumbnailCache {
    tx: Sender<ThumbnailMessage>,
    rx: Receiver<ThumbnailMessage>,
    entries: HashMap<PathBuf, CacheEntry>,
    lru: VecDeque<PathBuf>,
    pending: HashSet<PathBuf>,
    file_icons: FileIconCache,
    remote_drives: HashSet<char>,
    network_drives_known: bool,
}

impl Default for ThumbnailCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ThumbnailCache {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            entries: HashMap::new(),
            lru: VecDeque::new(),
            pending: HashSet::new(),
            file_icons: FileIconCache::new(),
            remote_drives: HashSet::new(),
            network_drives_known: false,
        }
    }

    /// Actualiza las letras de unidad remotas conocidas.
    pub fn set_network_drives(&mut self, remote_drives: HashSet<char>) {
        self.remote_drives = remote_drives;
        self.network_drives_known = true;
    }

    /// Pide una miniatura si aún no está en caché y hay hueco para más trabajo.
    pub fn request(&mut self, ctx: &egui::Context, path: &Path) {
        if self.entries.contains_key(path) || self.pending.contains(path) {
            return;
        }
        let max_in_flight =
            if !self.network_drives_known || network::is_network_path(path, &self.remote_drives) {
                MAX_IN_FLIGHT_UNC
            } else {
                MAX_IN_FLIGHT
            };
        if self.pending.len() >= max_in_flight {
            return;
        }

        let path = path.to_path_buf();
        let worker_path = path.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let network =
            !self.network_drives_known || network::is_network_path(&path, &self.remote_drives);
        self.pending.insert(path);
        thread::spawn(move || {
            let result = load_thumbnail(&worker_path, network);
            let _ = tx.send(ThumbnailMessage::Loaded {
                path: worker_path,
                result,
            });
            ctx.request_repaint();
        });
    }

    /// Recoge resultados y libera texturas antiguas cuando se supera el límite.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(ThumbnailMessage::Loaded { path, result }) = self.rx.try_recv() {
            self.pending.remove(&path);
            match result {
                Ok(data) => {
                    let image = ColorImage::from_rgba_unmultiplied(
                        [data.width as usize, data.height as usize],
                        &data.rgba,
                    );
                    let texture = ctx.load_texture(
                        format!("yex_thumb_{}", self.lru.len()),
                        image,
                        TextureOptions::LINEAR,
                    );
                    self.entries
                        .insert(path.clone(), CacheEntry::Ready(texture));
                    self.touch(&path);
                }
                Err(_) => {
                    self.entries.insert(path.clone(), CacheEntry::Failed);
                    self.touch(&path);
                }
            }
            self.trim();
        }
        self.file_icons.poll(ctx);
    }

    /// Devuelve el icono nativo asociado a un archivo.
    pub fn file_icon(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        large: bool,
    ) -> Option<TextureHandle> {
        self.file_icons
            .texture(ctx, path, large, &self.remote_drives)
    }

    /// Devuelve el icono nativo asociado a un nombre de archivo sin tocar el disco.
    pub fn file_icon_by_name(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        large: bool,
    ) -> Option<TextureHandle> {
        self.file_icons.texture_for_name(ctx, name, large)
    }

    /// Devuelve la textura marcándola como la más reciente de la LRU.
    pub fn texture(&mut self, path: &Path) -> Option<&TextureHandle> {
        if !matches!(self.entries.get(path), Some(CacheEntry::Ready(_))) {
            return None;
        }
        self.touch(path);
        match self.entries.get(path) {
            Some(CacheEntry::Ready(texture)) => Some(texture),
            _ => None,
        }
    }

    fn touch(&mut self, path: &Path) {
        if let Some(position) = self.lru.iter().position(|candidate| candidate == path) {
            self.lru.remove(position);
        }
        self.lru.push_back(path.to_path_buf());
    }

    fn trim(&mut self) {
        while self.entries.len() > MAX_THUMBNAILS {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

/// Extensiones que el decodificador de imágenes puede abrir con las features
/// habilitadas en `Cargo.toml`.
pub fn is_thumbnailable(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp"
    )
}

fn load_thumbnail(path: &Path, network: bool) -> Result<ThumbnailData, String> {
    let metadata =
        fs::metadata(path).map_err(|err| format!("No se pudo leer «{}»: {err}", path.display()))?;
    let network = network || network::is_unc_path(path) || network::is_remote_drive(path);
    let max_bytes = if network {
        MAX_FILE_BYTES_UNC
    } else {
        MAX_FILE_BYTES
    };
    if metadata.len() > max_bytes {
        return Err("La imagen es demasiado grande para una miniatura.".to_owned());
    }

    let image =
        image::open(path).map_err(|err| format!("No se pudo decodificar la imagen: {err}"))?;
    let image =
        if image.width() > THUMBNAIL_MAX_DIMENSION || image.height() > THUMBNAIL_MAX_DIMENSION {
            image.thumbnail(THUMBNAIL_MAX_DIMENSION, THUMBNAIL_MAX_DIMENSION)
        } else {
            image
        };
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();

    Ok(ThumbnailData {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "yex_thumbnail_test_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&path).expect("crear temporal");
        path
    }

    #[test]
    fn recognises_supported_image_extensions() {
        assert!(is_thumbnailable("foto.PNG"));
        assert!(is_thumbnailable("retrato.jpeg"));
        assert!(is_thumbnailable("imagen.webp"));
        assert!(!is_thumbnailable("nota.txt"));
        assert!(!is_thumbnailable("sin_extension"));
    }

    #[test]
    fn loads_a_thumbnail_asynchronously() {
        let root = temp_dir("load");
        let path = root.join("pixel.png");
        let image = image::RgbaImage::from_pixel(4, 2, image::Rgba([220, 40, 40, 255]));
        image.save(&path).expect("guardar png");

        let ctx = egui::Context::default();
        let mut cache = ThumbnailCache::new();
        cache.request(&ctx, &path);

        let deadline = Instant::now() + Duration::from_secs(5);
        while !cache.pending.is_empty() {
            cache.poll(&ctx);
            if Instant::now() > deadline {
                panic!("la miniatura no terminó a tiempo");
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        assert!(cache.texture(&path).is_some());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn cache_is_limited_to_max_thumbnails() {
        let ctx = egui::Context::default();
        let mut cache = ThumbnailCache::new();
        let rgba = [255u8, 255, 255, 255];

        for index in 0..(MAX_THUMBNAILS + 5) {
            let path = PathBuf::from(format!(r"C:\tmp\thumb_{index}.png"));
            let texture = ctx.load_texture(
                format!("test_thumb_{index}"),
                ColorImage::from_rgba_unmultiplied([1, 1], &rgba),
                TextureOptions::LINEAR,
            );
            cache
                .entries
                .insert(path.clone(), CacheEntry::Ready(texture));
            cache.touch(&path);
            cache.trim();
        }

        assert_eq!(cache.entries.len(), MAX_THUMBNAILS);
    }
}
