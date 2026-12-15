//! Iconos nativos de Windows por extensión y por ruta.
//!
//! `SHGetFileInfoW` con `SHGFI_USEFILEATTRIBUTES` resuelve el icono asociado a
//! una extensión sin tocar el disco. Los iconos de `.exe`, `.ico` y `.lnk`
//! dependen del archivo concreto, así que se cargan en un hilo de trabajo.
//! En rutas de red (UNC) nunca se consulta el archivo real: se usa siempre el
//! icono genérico de la extensión.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

const MAX_PATH_ICONS_IN_FLIGHT: usize = 8;

#[derive(Clone)]
struct IconData {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

struct PathIconMessage {
    path: PathBuf,
    large: bool,
    data: Option<IconData>,
}

#[derive(Default)]
pub struct FileIconCache {
    extension_icons: HashMap<(String, bool), Option<TextureHandle>>,
    path_icons: HashMap<(PathBuf, bool), Option<TextureHandle>>,
    pending: HashSet<(PathBuf, bool)>,
    tx: Option<Sender<PathIconMessage>>,
    rx: Option<Receiver<PathIconMessage>>,
    next_texture_id: u64,
}

impl FileIconCache {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx: Some(tx),
            rx: Some(rx),
            ..Self::default()
        }
    }

    /// Devuelve la textura del icono nativo, cargándola si es la primera vez.
    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        large: bool,
        remote_drives: &HashSet<char>,
    ) -> Option<TextureHandle> {
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        if uses_path_specific_icon(&extension, path, remote_drives) {
            let key = (path.to_path_buf(), large);
            if let Some(cached) = self.path_icons.get(&key) {
                return cached.clone();
            }
            if !self.pending.contains(&key)
                && self.pending.len() < MAX_PATH_ICONS_IN_FLIGHT
                && let Some(tx) = &self.tx
            {
                let tx = tx.clone();
                let worker_path = path.to_path_buf();
                let remote_drives = remote_drives.clone();
                let ctx = ctx.clone();
                self.pending.insert(key);
                thread::spawn(move || {
                    let data = load_path_icon(&worker_path, large, &remote_drives);
                    let _ = tx.send(PathIconMessage {
                        path: worker_path,
                        large,
                        data,
                    });
                    ctx.request_repaint();
                });
            }
            return None;
        }

        let key = (extension, large);
        if let Some(cached) = self.extension_icons.get(&key) {
            return cached.clone();
        }

        let data = load_extension_icon(&key.0, large);
        let texture = data.map(|data| self.create_texture(ctx, data));
        self.extension_icons.insert(key, texture.clone());
        texture
    }

    /// Devuelve el icono nativo de Windows asociado solo a la extensión del nombre
    /// (`SHGFI_USEFILEATTRIBUTES`), sin tocar el disco. Útil para ubicaciones virtuales
    /// como la Papelera de reciclaje.
    pub fn texture_for_name(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        large: bool,
    ) -> Option<TextureHandle> {
        let extension = Path::new(name)
            .extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let key = (extension, large);
        if let Some(cached) = self.extension_icons.get(&key) {
            return cached.clone();
        }

        let data = load_extension_icon(&key.0, large);
        let texture = data.map(|data| self.create_texture(ctx, data));
        self.extension_icons.insert(key, texture.clone());
        texture
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let mut messages = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(message) = rx.try_recv() {
                messages.push(message);
            }
        }
        for message in messages {
            self.pending.remove(&(message.path.clone(), message.large));
            let texture = message.data.map(|data| self.create_texture(ctx, data));
            self.path_icons
                .insert((message.path, message.large), texture);
        }
    }

    fn create_texture(&mut self, ctx: &egui::Context, data: IconData) -> TextureHandle {
        let image = ColorImage::from_rgba_unmultiplied(
            [data.width as usize, data.height as usize],
            &data.rgba,
        );
        let id = self.next_texture_id;
        self.next_texture_id = self.next_texture_id.wrapping_add(1);
        ctx.load_texture(format!("yex_file_icon_{id}"), image, TextureOptions::LINEAR)
    }
}

fn is_path_specific(extension: &str) -> bool {
    matches!(extension, "exe" | "ico" | "lnk")
}

/// Los iconos por ruta solo se usan en discos locales; en UNC o unidades
/// mapeadas se resuelve la extensión con `SHGFI_USEFILEATTRIBUTES` para no
/// tocar la red.
fn uses_path_specific_icon(extension: &str, path: &Path, remote_drives: &HashSet<char>) -> bool {
    is_path_specific(extension) && !crate::network::is_network_path(path, remote_drives)
}

fn load_extension_icon(extension: &str, large: bool) -> Option<IconData> {
    let file_name = if extension.is_empty() {
        "archivo".to_owned()
    } else {
        format!("archivo.{extension}")
    };
    load_icon(&file_name, true, large)
}

fn load_path_icon(path: &Path, large: bool, remote_drives: &HashSet<char>) -> Option<IconData> {
    if crate::network::is_network_path(path, remote_drives) || crate::network::is_remote_drive(path)
    {
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        return load_extension_icon(&extension, large);
    }

    let path = path.to_string_lossy();
    load_icon(&path, false, large)
}

#[cfg(windows)]
fn load_icon(path: &str, use_file_attributes: bool, large: bool) -> Option<IconData> {
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows_sys::Win32::UI::Shell::{
        SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES,
        SHGetFileInfoW,
    };

    let wide_path: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let mut flags = SHGFI_ICON;
    flags |= if large {
        SHGFI_LARGEICON
    } else {
        SHGFI_SMALLICON
    };
    if use_file_attributes {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }

    let result = unsafe {
        SHGetFileInfoW(
            wide_path.as_ptr(),
            if use_file_attributes {
                FILE_ATTRIBUTE_NORMAL
            } else {
                0
            },
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if result == 0 || info.hIcon.is_null() {
        return None;
    }

    let icon = OwnedIcon(info.hIcon);
    unsafe { icon_to_rgba(icon.0) }
}

#[cfg(not(windows))]
fn load_icon(_path: &str, _use_file_attributes: bool, _large: bool) -> Option<IconData> {
    None
}

#[cfg(windows)]
struct OwnedIcon(windows_sys::Win32::UI::WindowsAndMessaging::HICON);

#[cfg(windows)]
impl Drop for OwnedIcon {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

        unsafe {
            DestroyIcon(self.0);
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
            unsafe {
                DeleteDC(self.0);
            }
        }
    }
}

#[cfg(windows)]
unsafe fn icon_to_rgba(
    icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
) -> Option<IconData> {
    use std::ffi::c_void;
    use std::mem::size_of;

    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS,
        GetDIBits, GetObjectW, HGDIOBJ, RGBQUAD,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    /// `BITMAPINFO` solo reserva un `RGBQUAD`, pero `GetDIBits` con 1 bpp
    /// necesita espacio para las dos entradas de la paleta.
    #[repr(C)]
    struct BitmapInfo1Bpp {
        header: BITMAPINFOHEADER,
        colors: [RGBQUAD; 2],
    }

    let mut info: ICONINFO = unsafe { std::mem::zeroed() };
    if unsafe { GetIconInfo(icon, &mut info) } == 0 {
        return None;
    }
    let color = OwnedBitmap(info.hbmColor);
    let mask = OwnedBitmap(info.hbmMask);
    if color.0.is_null() {
        return None;
    }

    let mut bitmap: BITMAP = unsafe { std::mem::zeroed() };
    let loaded = unsafe {
        GetObjectW(
            color.0 as HGDIOBJ,
            size_of::<BITMAP>() as i32,
            &mut bitmap as *mut BITMAP as *mut c_void,
        )
    };
    if loaded == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        return None;
    }
    let width = bitmap.bmWidth as u32;
    let height = bitmap.bmHeight as u32;
    if width > 1024 || height > 1024 {
        return None;
    }

    let dc = OwnedDc(unsafe { CreateCompatibleDC(std::ptr::null_mut()) });
    if dc.0.is_null() {
        return None;
    }

    let mut bitmap_info: BITMAPINFO = unsafe { std::mem::zeroed() };
    bitmap_info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bitmap_info.bmiHeader.biWidth = width as i32;
    bitmap_info.bmiHeader.biHeight = -(height as i32);
    bitmap_info.bmiHeader.biPlanes = 1;
    bitmap_info.bmiHeader.biBitCount = 32;
    bitmap_info.bmiHeader.biCompression = BI_RGB;

    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let lines = unsafe {
        GetDIBits(
            dc.0,
            color.0,
            0,
            height,
            pixels.as_mut_ptr() as *mut c_void,
            &mut bitmap_info,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    let all_alpha_zero = pixels.chunks_exact(4).all(|pixel| pixel[3] == 0);
    if all_alpha_zero {
        let mask_stride = (width as usize).div_ceil(32) * 4;
        let mut mask_info = BitmapInfo1Bpp {
            header: bitmap_info.bmiHeader,
            colors: [RGBQUAD::default(); 2],
        };
        mask_info.header.biBitCount = 1;
        mask_info.header.biSizeImage = (mask_stride * height as usize) as u32;
        let mut mask_bits = vec![0u8; mask_stride * height as usize];
        let mask_lines = if mask.0.is_null() {
            0
        } else {
            unsafe {
                GetDIBits(
                    dc.0,
                    mask.0,
                    0,
                    height,
                    mask_bits.as_mut_ptr() as *mut c_void,
                    &mut mask_info as *mut BitmapInfo1Bpp as *mut BITMAPINFO,
                    DIB_RGB_COLORS,
                )
            }
        };

        if mask_lines != 0 {
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let transparent =
                        (mask_bits[y * mask_stride + x / 8] >> (7 - (x % 8))) & 1 == 1;
                    pixels[(y * width as usize + x) * 4 + 3] = if transparent { 0 } else { 255 };
                }
            }
        } else {
            for pixel in pixels.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
    }

    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    Some(IconData {
        width,
        height,
        rgba: pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_specific_extensions_are_case_insensitive() {
        assert!(is_path_specific("exe"));
        assert!(is_path_specific("ico"));
        assert!(is_path_specific("lnk"));
        assert!(!is_path_specific("txt"));
    }

    #[test]
    fn unc_paths_never_use_path_specific_icons() {
        let no_remote = HashSet::new();
        let remote: HashSet<char> = ['Y', 'Z'].into_iter().collect();

        assert!(!uses_path_specific_icon(
            "exe",
            Path::new(r"\\servidor\recurso\programa.exe"),
            &no_remote
        ));
        assert!(!uses_path_specific_icon(
            "ico",
            Path::new(r"\\servidor\recurso\icono.ico"),
            &no_remote
        ));
        assert!(!uses_path_specific_icon(
            "lnk",
            Path::new(r"\\servidor\recurso\acceso.lnk"),
            &no_remote
        ));
        assert!(!uses_path_specific_icon(
            "exe",
            Path::new(r"Y:\programa.exe"),
            &remote
        ));
        assert!(uses_path_specific_icon(
            "exe",
            Path::new(r"C:\Windows\notepad.exe"),
            &remote
        ));
    }

    #[cfg(windows)]
    #[test]
    fn native_icon_for_text_extension_decodes_to_rgba() {
        let icon = load_extension_icon("txt", false).expect("icono nativo de .txt");
        assert!(icon.width > 0);
        assert!(icon.height > 0);
        assert_eq!(
            icon.rgba.len(),
            icon.width as usize * icon.height as usize * 4
        );
        assert!(icon.rgba.chunks_exact(4).any(|pixel| pixel[3] > 0));
    }
}
