//! Miniaturas de imágenes, vídeos y documentos para las vistas de iconos.
//!
//! Usa un pool pequeño de 2 hilos de trabajo dedicados con COM STA (RAII) para
//! extraer miniaturas de vídeo y documentos mediante `IShellItemImageFactory::GetImage`
//! reutilizando la caché global del Shell de Windows, y decodificación ligera en
//! memoria para imágenes estándar. La caché GPU es una LRU acotada y las peticiones
//! pendientes se cancelan inmediatamente al cambiar de carpeta o modo de vista.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::file_icons::FileIconCache;
use crate::network;

pub const MAX_THUMBNAILS: usize = 220;

const WORKER_COUNT: usize = 2;
const MAX_QUEUED_JOBS: usize = 64;
const MAX_IN_FLIGHT_UNC: usize = 1;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILE_BYTES_UNC: u64 = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum ThumbnailMessage {
    Loaded {
        path: PathBuf,
        size: u32,
        generation: u64,
        result: Result<ThumbnailData, String>,
    },
}

#[derive(Debug)]
pub struct ThumbnailData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct ThumbnailJob {
    path: PathBuf,
    size: u32,
    generation: u64,
    network: bool,
    ctx: egui::Context,
}

#[derive(Default)]
struct WorkQueue {
    jobs: VecDeque<ThumbnailJob>,
    closed: bool,
}

enum CacheEntry {
    Ready(TextureHandle),
    Failed,
}

pub struct ThumbnailCache {
    rx: Receiver<ThumbnailMessage>,
    queue: Arc<(Mutex<WorkQueue>, Condvar)>,
    generation: Arc<AtomicU64>,
    entries: HashMap<(PathBuf, u32), CacheEntry>,
    lru: VecDeque<(PathBuf, u32)>,
    pending: HashSet<(PathBuf, u32)>,
    file_icons: FileIconCache,
    remote_drives: HashSet<char>,
    network_drives_known: bool,
    next_texture_id: u64,
}

impl Default for ThumbnailCache {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ThumbnailCache {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.queue;
        let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
        queue.closed = true;
        queue.jobs.clear();
        cvar.notify_all();
    }
}

impl ThumbnailCache {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<ThumbnailMessage>();
        let queue = Arc::new((Mutex::new(WorkQueue::default()), Condvar::new()));
        let generation = Arc::new(AtomicU64::new(1));

        for worker_idx in 0..WORKER_COUNT {
            let worker_queue = Arc::clone(&queue);
            let worker_gen = Arc::clone(&generation);
            let worker_tx = tx.clone();
            let _ = thread::Builder::new()
                .name(format!("yex-thumb-{worker_idx}"))
                .spawn(move || {
                    worker_loop(worker_queue, worker_gen, worker_tx);
                });
        }

        Self {
            rx,
            queue,
            generation,
            entries: HashMap::new(),
            lru: VecDeque::new(),
            pending: HashSet::new(),
            file_icons: FileIconCache::new(),
            remote_drives: HashSet::new(),
            network_drives_known: false,
            next_texture_id: 0,
        }
    }

    /// Actualiza las letras de unidad remotas conocidas.
    pub fn set_network_drives(&mut self, remote_drives: HashSet<char>) {
        self.remote_drives = remote_drives;
        self.network_drives_known = true;
    }

    /// Cancela y descarta todas las peticiones de miniaturas pendientes (p. ej. al
    /// cambiar de carpeta o de modo de vista).
    pub fn cancel_pending(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.pending.clear();
        let (lock, _) = &*self.queue;
        let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
        queue.jobs.clear();
    }

    /// Pide una miniatura para `path` al tamaño `size` (px) si aún no está en caché.
    pub fn request(&mut self, ctx: &egui::Context, path: &Path, size: u32) {
        let size = size.clamp(48, 256);
        let key = (path.to_path_buf(), size);
        if self.entries.contains_key(&key) || self.pending.contains(&key) {
            return;
        }
        let network =
            !self.network_drives_known || network::is_network_path(path, &self.remote_drives);
        if network && self.pending.len() >= MAX_IN_FLIGHT_UNC {
            return;
        }
        if self.pending.len() >= MAX_QUEUED_JOBS {
            return;
        }

        let current_gen = self.generation.load(Ordering::Relaxed);
        let job = ThumbnailJob {
            path: key.0.clone(),
            size,
            generation: current_gen,
            network,
            ctx: ctx.clone(),
        };

        let (lock, cvar) = &*self.queue;
        {
            let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
            if queue.closed || queue.jobs.len() >= MAX_QUEUED_JOBS {
                return;
            }
            queue.jobs.push_back(job);
        }
        self.pending.insert(key);
        cvar.notify_one();
    }

    /// Recoge resultados y libera texturas antiguas cuando se supera el límite LRU.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let current_gen = self.generation.load(Ordering::Relaxed);
        while let Ok(ThumbnailMessage::Loaded {
            path,
            size,
            generation,
            result,
        }) = self.rx.try_recv()
        {
            let key = (path, size);
            self.pending.remove(&key);
            if generation != current_gen {
                continue;
            }
            match result {
                Ok(data) => {
                    let image = ColorImage::from_rgba_unmultiplied(
                        [data.width as usize, data.height as usize],
                        &data.rgba,
                    );
                    let tex_id = self.next_texture_id;
                    self.next_texture_id = self.next_texture_id.wrapping_add(1);
                    let texture = ctx.load_texture(
                        format!("yex_thumb_{tex_id}"),
                        image,
                        TextureOptions::LINEAR,
                    );
                    self.entries
                        .insert(key.clone(), CacheEntry::Ready(texture));
                    self.touch(&key);
                }
                Err(_) => {
                    self.entries.insert(key.clone(), CacheEntry::Failed);
                    self.touch(&key);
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
    pub fn texture(&mut self, path: &Path, size: u32) -> Option<&TextureHandle> {
        let size = size.clamp(48, 256);
        let key = (path.to_path_buf(), size);
        if !matches!(self.entries.get(&key), Some(CacheEntry::Ready(_))) {
            return None;
        }
        self.touch(&key);
        match self.entries.get(&key) {
            Some(CacheEntry::Ready(texture)) => Some(texture),
            _ => None,
        }
    }

    fn touch(&mut self, key: &(PathBuf, u32)) {
        if let Some(position) = self.lru.iter().position(|candidate| candidate == key) {
            self.lru.remove(position);
        }
        self.lru.push_back(key.clone());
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

fn worker_loop(
    queue: Arc<(Mutex<WorkQueue>, Condvar)>,
    generation: Arc<AtomicU64>,
    tx: Sender<ThumbnailMessage>,
) {
    #[cfg(windows)]
    let _com_guard = ComStaGuard::new();

    let (lock, cvar) = &*queue;
    loop {
        let job = {
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            while guard.jobs.is_empty() && !guard.closed {
                guard = cvar.wait(guard).unwrap_or_else(|p| p.into_inner());
            }
            if guard.closed {
                return;
            }
            guard.jobs.pop_front()
        };

        let Some(job) = job else {
            continue;
        };
        if job.generation != generation.load(Ordering::Relaxed) {
            continue;
        }

        let result = load_thumbnail(&job.path, job.size, job.network);
        if job.generation != generation.load(Ordering::Relaxed) {
            continue;
        }

        let ctx = job.ctx;
        let _ = tx.send(ThumbnailMessage::Loaded {
            path: job.path,
            size: job.size,
            generation: job.generation,
            result,
        });
        ctx.request_repaint();
    }
}

/// Devuelve `true` si la extensión corresponde a un archivo de vídeo compatible
/// con extracción de miniaturas del Shell de Windows.
pub fn is_video_extension(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "mp4"
            | "mkv"
            | "avi"
            | "mov"
            | "webm"
            | "wmv"
            | "m4v"
            | "flv"
            | "mpg"
            | "mpeg"
            | "ts"
            | "m2ts"
            | "3gp"
            | "ogv"
    )
}

/// Extensiones de imagen que el decodificador integrado `image` soporta directamente.
fn is_direct_image_extension(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp"
    )
}

/// Extensiones de imagen adicionales o documentos con proveedor de miniaturas en Windows Shell.
fn is_shell_thumbnailable_extension(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "bmp"
            | "gif"
            | "tif"
            | "tiff"
            | "heic"
            | "avif"
            | "svg"
            | "pdf"
            | "docx"
            | "xlsx"
            | "pptx"
            | "odt"
            | "psd"
    )
}

/// Devuelve `true` si el archivo admite extracción de miniatura (imagen, vídeo o documento).
pub fn is_thumbnailable(name: &str) -> bool {
    is_direct_image_extension(name)
        || is_video_extension(name)
        || is_shell_thumbnailable_extension(name)
}

/// Acota el tamaño físico solicitado al Shell entre 48 y 256 px.
pub(crate) fn clamp_shell_thumbnail_size(size: u32) -> i32 {
    size.clamp(48, 256) as i32
}

fn load_thumbnail(path: &Path, size: u32, network: bool) -> Result<ThumbnailData, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let is_network = network || network::is_unc_path(path) || network::is_remote_drive(path);

    if is_direct_image_extension(&name) {
        return load_direct_image_thumbnail(path, size, is_network);
    }

    #[cfg(windows)]
    {
        load_shell_thumbnail(path, size, is_network)
    }

    #[cfg(not(windows))]
    {
        let _ = (size, is_network);
        Err("Las miniaturas del Shell solo están disponibles en Windows.".to_owned())
    }
}

fn load_direct_image_thumbnail(
    path: &Path,
    max_dim: u32,
    network: bool,
) -> Result<ThumbnailData, String> {
    let metadata =
        fs::metadata(path).map_err(|err| format!("No se pudo leer «{}»: {err}", path.display()))?;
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
    let image = if image.width() > max_dim || image.height() > max_dim {
        image.thumbnail(max_dim, max_dim)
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

#[cfg(windows)]
struct ComStaGuard {
    initialized: bool,
}

#[cfg(windows)]
impl ComStaGuard {
    fn new() -> Self {
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
        };

        // SAFETY: Inicialización COM STA por hilo worker dedicado; liberada en `Drop`.
        let initialized = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok()
        };
        Self { initialized }
    }
}

#[cfg(windows)]
impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Empareja `CoInitializeEx` en el mismo hilo al salir del worker.
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
struct OwnedBitmap(windows_sys::Win32::Graphics::Gdi::HBITMAP);

#[cfg(windows)]
impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};

        if !self.0.is_null() {
            // SAFETY: `self.0` es un `HBITMAP` propiedad exclusiva de `OwnedBitmap`.
            unsafe {
                DeleteObject(self.0 as HGDIOBJ);
            }
        }
    }
}

#[cfg(windows)]
struct OwnedDc(windows_sys::Win32::Graphics::Gdi::HDC);

#[cfg(windows)]
impl Drop for OwnedDc {
    fn drop(&mut self) {
        use windows_sys::Win32::Graphics::Gdi::DeleteDC;

        if !self.0.is_null() {
            // SAFETY: `self.0` fue creado con `CreateCompatibleDC` y es propiedad exclusiva de `OwnedDc`.
            unsafe {
                DeleteDC(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn load_shell_thumbnail(path: &Path, size: u32, network: bool) -> Result<ThumbnailData, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
        SIIGBF_INCACHEONLY, SIIGBF_THUMBNAILONLY,
    };
    use windows::core::PCWSTR;

    let normalized = crate::shell::normalize_shell_path(path);
    let wide: Vec<u16> = normalized
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` es una cadena UTF-16 terminada en nulo y COM STA está inicializado en este hilo.
    // `IShellItemImageFactory` es un wrapper COM RAII que libera la interfaz en `Drop`.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
            .map_err(|err| format!("IShellItemImageFactory no disponible: {err}"))?;

    let dim = clamp_shell_thumbnail_size(size);
    let try_image = |dim: i32, flags: windows::Win32::UI::Shell::SIIGBF| -> Result<ThumbnailData, String> {
        // SAFETY: `factory` es un objeto COM válido; el `HBITMAP` devuelto se transfiere a `OwnedBitmap`.
        let hbitmap = unsafe { factory.GetImage(SIZE { cx: dim, cy: dim }, flags) }
            .map_err(|err| format!("GetImage sin miniatura: {err}"))?;
        let owned = OwnedBitmap(hbitmap.0 as windows_sys::Win32::Graphics::Gdi::HBITMAP);
        if owned.0.is_null() {
            return Err("GetImage devolvió un HBITMAP nulo.".to_owned());
        }
        // SAFETY: `owned.0` es un `HBITMAP` válido que permanece vivo durante toda la conversión.
        unsafe { hbitmap_to_rgba(owned.0) }
            .ok_or_else(|| "No se pudo convertir el HBITMAP de la miniatura a RGBA.".to_owned())
    };

    if network {
        return try_image(dim, SIIGBF_THUMBNAILONLY | SIIGBF_INCACHEONLY);
    }

    let mut last_error = String::new();
    for flags in [
        SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
        SIIGBF_THUMBNAILONLY,
    ] {
        match try_image(dim, flags) {
            Ok(data) => return Ok(data),
            Err(err) => last_error = err,
        }
    }
    if dim > 160 {
        match try_image(160, SIIGBF_THUMBNAILONLY) {
            Ok(data) => return Ok(data),
            Err(err) => last_error = err,
        }
    }
    Err(last_error)
}

#[cfg(windows)]
unsafe fn hbitmap_to_rgba(
    hbitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
) -> Option<ThumbnailData> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS,
        GetDIBits, GetObjectW, HGDIOBJ,
    };

    let mut bitmap = BITMAP::default();
    // SAFETY: `hbitmap` es un `HBITMAP` válido garantizado por el llamador y `bitmap` es POD en pila.
    let loaded = unsafe {
        GetObjectW(
            hbitmap as HGDIOBJ,
            i32::try_from(size_of::<BITMAP>()).unwrap_or(0),
            (&raw mut bitmap).cast::<c_void>(),
        )
    };
    if loaded == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        return None;
    }
    let width = u32::try_from(bitmap.bmWidth).ok()?;
    let height = u32::try_from(bitmap.bmHeight).ok()?;
    if width > 4096 || height > 4096 {
        return None;
    }

    // SAFETY: `CreateCompatibleDC(null)` crea un DC de memoria compatible con la pantalla, liberado por `OwnedDc`.
    let dc = OwnedDc(unsafe { CreateCompatibleDC(std::ptr::null_mut()) });
    if dc.0.is_null() {
        return None;
    }

    let mut bitmap_info = BITMAPINFO::default();
    bitmap_info.bmiHeader.biSize = u32::try_from(size_of::<BITMAPINFOHEADER>()).unwrap_or(0);
    bitmap_info.bmiHeader.biWidth = i32::try_from(width).ok()?;
    bitmap_info.bmiHeader.biHeight = -i32::try_from(height).ok()?;
    bitmap_info.bmiHeader.biPlanes = 1;
    bitmap_info.bmiHeader.biBitCount = 32;
    bitmap_info.bmiHeader.biCompression = BI_RGB;

    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    // SAFETY: `pixels` tiene tamaño exacto `width * height * 4` bytes para 32 bpp y `dc.0`/`hbitmap` son válidos.
    let lines = unsafe {
        GetDIBits(
            dc.0,
            hbitmap,
            0,
            height,
            pixels.as_mut_ptr().cast::<c_void>(),
            &mut bitmap_info,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    // Muchos proveedores de vídeo devuelven DIBs de 32 bpp con canal alfa a 0 (BGRX).
    let all_alpha_zero = pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 0);
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        if all_alpha_zero {
            px[3] = 255;
        }
    }

    let mut width = width;
    let mut height = height;
    if width > 256 || height > 256 {
        let image = image::RgbaImage::from_raw(width, height, pixels)?;
        let scale = 256.0 / f64::from(width.max(height));
        let target_width = ((f64::from(width) * scale).round() as u32).clamp(1, 256);
        let target_height = ((f64::from(height) * scale).round() as u32).clamp(1, 256);
        let resized = image::imageops::resize(
            &image,
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        );
        let (new_width, new_height) = resized.dimensions();
        width = new_width;
        height = new_height;
        pixels = resized.into_raw();
    }

    Some(ThumbnailData {
        width,
        height,
        rgba: pixels,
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
    fn recognises_supported_image_video_and_document_extensions() {
        assert!(is_thumbnailable("foto.PNG"));
        assert!(is_thumbnailable("retrato.jpeg"));
        assert!(is_thumbnailable("imagen.webp"));
        assert!(is_thumbnailable("pelicula.mp4"));
        assert!(is_thumbnailable("clip.MKV"));
        assert!(is_thumbnailable("grabacion.avi"));
        assert!(is_thumbnailable("camara.mov"));
        assert!(is_thumbnailable("stream.webm"));
        assert!(is_thumbnailable("video.wmv"));
        assert!(is_thumbnailable("home.m4v"));
        assert!(is_thumbnailable("informe.pdf"));
        assert!(!is_thumbnailable("nota.txt"));
        assert!(!is_thumbnailable("sin_extension"));

        assert!(is_video_extension("clip.mp4"));
        assert!(is_video_extension("serie.MKV"));
        assert!(is_video_extension("movie.webm"));
        assert!(!is_video_extension("foto.png"));
        assert!(!is_video_extension("informe.pdf"));
    }

    #[test]
    fn loads_a_thumbnail_asynchronously() {
        let root = temp_dir("load");
        let path = root.join("pixel.png");
        let image = image::RgbaImage::from_pixel(4, 2, image::Rgba([220, 40, 40, 255]));
        image.save(&path).expect("guardar png");

        let ctx = egui::Context::default();
        let mut cache = ThumbnailCache::new();
        cache.request(&ctx, &path, 160);

        let deadline = Instant::now() + Duration::from_secs(5);
        while !cache.pending.is_empty() {
            cache.poll(&ctx);
            if Instant::now() > deadline {
                panic!("la miniatura no terminó a tiempo");
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        assert!(cache.texture(&path, 160).is_some());
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn cache_is_limited_to_max_thumbnails_lru() {
        let ctx = egui::Context::default();
        let mut cache = ThumbnailCache::new();
        let rgba = [255u8, 255, 255, 255];

        for index in 0..(MAX_THUMBNAILS + 10) {
            let key = (PathBuf::from(format!(r"C:\tmp\thumb_{index}.png")), 160);
            let texture = ctx.load_texture(
                format!("test_thumb_{index}"),
                ColorImage::from_rgba_unmultiplied([1, 1], &rgba),
                TextureOptions::LINEAR,
            );
            cache
                .entries
                .insert(key.clone(), CacheEntry::Ready(texture));
            cache.touch(&key);
            cache.trim();
        }

        assert_eq!(cache.entries.len(), MAX_THUMBNAILS);
        assert!(
            cache
                .texture(Path::new(r"C:\tmp\thumb_0.png"), 160)
                .is_none()
        );
        assert!(
            cache
                .texture(
                    Path::new(&format!(r"C:\tmp\thumb_{}.png", MAX_THUMBNAILS + 9)),
                    160
                )
                .is_some()
        );
    }

    #[test]
    fn cancel_pending_bumps_generation_and_clears_queue() {
        let mut cache = ThumbnailCache::new();
        let gen_before = cache.generation.load(Ordering::Relaxed);
        cache.pending.insert((PathBuf::from(r"C:\tmp\a.mp4"), 160));
        cache.cancel_pending();
        assert!(cache.generation.load(Ordering::Relaxed) > gen_before);
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn clamp_shell_thumbnail_size_keeps_physical_size_in_supported_range() {
        assert_eq!(clamp_shell_thumbnail_size(0), 48);
        assert_eq!(clamp_shell_thumbnail_size(47), 48);
        assert_eq!(clamp_shell_thumbnail_size(48), 48);
        assert_eq!(clamp_shell_thumbnail_size(96), 96);
        assert_eq!(clamp_shell_thumbnail_size(160), 160);
        assert_eq!(clamp_shell_thumbnail_size(256), 256);
        assert_eq!(clamp_shell_thumbnail_size(320), 256);
        assert_eq!(clamp_shell_thumbnail_size(512), 256);
        assert_eq!(clamp_shell_thumbnail_size(u32::MAX), 256);

        for size in [0, 47, 96, 160, 256, 320, 512, u32::MAX] {
            let clamped = clamp_shell_thumbnail_size(size);
            assert!((48..=256).contains(&clamped));
        }
    }
}
