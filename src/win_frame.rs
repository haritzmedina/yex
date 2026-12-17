//! Marco de ventana nativo de Windows 11 con barra de título unificada.
//!
//! Usa subclass Win32 (`WM_NCCALCSIZE` + `WM_NCHITTEST`) junto con DWM
//! (`DWMWA_WINDOW_CORNER_PREFERENCE`, `DwmExtendFrameIntoClientArea` y
//! `DWMWA_USE_IMMERSIVE_DARK_MODE`) para conservar esquinas redondeadas, sombra
//! nativa, redimensionado desde todos los bordes, Aero Snap y compensación del
//! marco invisible al maximizar, con 0 I/O y 0% CPU en reposo.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, HTCAPTION, HTCLIENT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed, NCCALCSIZE_PARAMS,
    PostMessageW, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    ShowWindow, WM_CLOSE, WM_DWMCOMPOSITIONCHANGED, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST,
};

/// Identificador único del subclass instalado mediante `SetWindowSubclass`.
const SUBCLASS_ID: usize = 0x5945_5846;

/// Parámetros de geometría en puntos lógicos para actualizar el hit-test de la barra de título.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TitlebarMetrics {
    pub(crate) pixels_per_point: f32,
    pub(crate) titlebar_height: f32,
    pub(crate) left_drag_end: f32,
    pub(crate) tabs_end: f32,
    pub(crate) right_controls_start: f32,
    pub(crate) top_resize: f32,
    pub(crate) overlay_open: bool,
}

/// Métricas en píxeles físicos actualizadas en cada frame para `WM_NCHITTEST` sin bloqueos.
pub(crate) struct TitlebarHitTest {
    titlebar_height_px: AtomicI32,
    left_drag_end_px: AtomicI32,
    tabs_end_px: AtomicI32,
    right_controls_start_px: AtomicI32,
    top_resize_px: AtomicI32,
    corner_resize_px: AtomicI32,
    overlay_open: AtomicBool,
}

impl Default for TitlebarHitTest {
    fn default() -> Self {
        Self {
            titlebar_height_px: AtomicI32::new(38),
            left_drag_end_px: AtomicI32::new(46),
            tabs_end_px: AtomicI32::new(46),
            right_controls_start_px: AtomicI32::new(1142),
            top_resize_px: AtomicI32::new(5),
            corner_resize_px: AtomicI32::new(12),
            overlay_open: AtomicBool::new(false),
        }
    }
}

impl TitlebarHitTest {
    pub(crate) fn update(&self, metrics: TitlebarMetrics) {
        let scale = metrics.pixels_per_point.max(0.5);
        self.titlebar_height_px.store(
            (metrics.titlebar_height * scale).round() as i32,
            Ordering::Relaxed,
        );
        self.left_drag_end_px.store(
            (metrics.left_drag_end * scale).round() as i32,
            Ordering::Relaxed,
        );
        self.tabs_end_px.store(
            (metrics.tabs_end * scale).round() as i32,
            Ordering::Relaxed,
        );
        self.right_controls_start_px.store(
            (metrics.right_controls_start * scale).round() as i32,
            Ordering::Relaxed,
        );
        self.top_resize_px.store(
            (metrics.top_resize * scale).round().max(4.0) as i32,
            Ordering::Relaxed,
        );
        self.corner_resize_px
            .store((12.0 * scale).round().max(8.0) as i32, Ordering::Relaxed);
        self.overlay_open
            .store(metrics.overlay_open, Ordering::Relaxed);
    }
}

struct SubclassState {
    #[cfg(feature = "hidden-qa")]
    ctx: eframe::egui::Context,
    hit_test: Arc<TitlebarHitTest>,
}

/// Instala el subclass Win32 y configura DWM para la ventana principal.
pub(crate) fn install(
    #[cfg(feature = "hidden-qa")] ctx: &eframe::egui::Context,
    hwnd_raw: isize,
    dark_mode: bool,
) -> Option<Arc<TitlebarHitTest>> {
    if hwnd_raw == 0 {
        return None;
    }
    let hwnd = hwnd_raw as HWND;
    let hit_test = Arc::new(TitlebarHitTest::default());

    // SAFETY: `hwnd` es el identificador de ventana válido de eframe; `corner_pref` es un `u32`
    // en pila cuyo tamaño coincide exactamente con `size_of::<u32>()`.
    unsafe {
        // Esquinas redondeadas nativas de Windows 11.
        let corner_pref = DWMWCP_ROUND as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const corner_pref).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4),
        );
    }

    apply_dark_mode(hwnd_raw, dark_mode);
    extend_dwm_frame(hwnd);

    let state = Box::new(SubclassState {
        #[cfg(feature = "hidden-qa")]
        ctx: ctx.clone(),
        hit_test: Arc::clone(&hit_test),
    });
    let state_ptr = Box::into_raw(state);

    // SAFETY: `hwnd` es una ventana válida del hilo actual; `state_ptr` es un `Box<SubclassState>`
    // cuyo ciclo de vida se transfiere al subclass y se libera en `WM_NCDESTROY` o si falla el registro.
    unsafe {
        if SetWindowSubclass(hwnd, Some(custom_subclass_proc), SUBCLASS_ID, state_ptr as usize) == 0
        {
            drop(Box::from_raw(state_ptr));
            return None;
        }

        // Fuerza a Windows a recalcular `WM_NCCALCSIZE` de inmediato.
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }

    Some(hit_test)
}

/// Actualiza el atributo de modo oscuro DWM (color del borde nativo de 1 px en Windows 11).
pub(crate) fn apply_dark_mode(hwnd_raw: isize, dark_mode: bool) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = hwnd_raw as HWND;
    let enabled: i32 = i32::from(dark_mode);
    // SAFETY: `hwnd` es no nulo y `enabled` vive durante toda la llamada a `DwmSetWindowAttribute`.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const enabled).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<i32>()).unwrap_or(4),
        );
    }
}

pub(crate) fn is_maximized(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    // SAFETY: `hwnd_raw` fue validado como no nulo; `IsZoomed` tolera handles inválidos devolviendo 0.
    unsafe { IsZoomed(hwnd_raw as HWND) != 0 }
}

pub(crate) fn minimize(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    // SAFETY: `hwnd_raw` es no nulo y `SW_MINIMIZE` es un comando estándar de `ShowWindow`.
    unsafe {
        let _ = ShowWindow(hwnd_raw as HWND, SW_MINIMIZE);
    }
}

pub(crate) fn toggle_maximize(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = hwnd_raw as HWND;
    // SAFETY: `hwnd` es no nulo y tanto `IsZoomed` como `ShowWindow` son seguras con un HWND válido.
    unsafe {
        let cmd = if IsZoomed(hwnd) != 0 {
            SW_RESTORE
        } else {
            SW_MAXIMIZE
        };
        let _ = ShowWindow(hwnd, cmd);
    }
}

pub(crate) fn request_close(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    // SAFETY: `hwnd_raw` es no nulo y `WM_CLOSE` no transporta punteros en `wparam`/`lparam`.
    unsafe {
        let _ = PostMessageW(hwnd_raw as HWND, WM_CLOSE, 0, 0);
    }
}

fn extend_dwm_frame(hwnd: HWND) {
    // Extender 1 px en la parte superior conserva la sombra y el redondeo nativo DWM
    // mientras el swapchain OpenGL cubre de forma opaca toda el área cliente.
    let margins = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 1,
        cyBottomHeight: 0,
    };
    // SAFETY: `margins` es una estructura POD válida en pila durante toda la llamada DWM.
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &raw const margins);
    }
}

unsafe extern "system" fn custom_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    dw_ref_data: usize,
) -> LRESULT {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let state_ptr = dw_ref_data as *mut SubclassState;
        if state_ptr.is_null() {
            // SAFETY: Delegación estándar a la cadena de subclasses cuando no hay estado.
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }

        #[cfg(feature = "hidden-qa")]
        if msg == crate::hidden_qa::MESSAGE && crate::hidden_qa::enqueue(wparam, lparam) {
            // SAFETY: `state_ptr` sigue vivo hasta `WM_NCDESTROY` y se accede en el hilo de la ventana.
            unsafe { &*state_ptr }.ctx.request_repaint();
            return 0;
        }

        match msg {
            WM_NCCALCSIZE if wparam != 0 => {
                // SAFETY: Cuando `msg == WM_NCCALCSIZE` y `wparam != 0`, Windows garantiza que
                // `lparam` apunta a un `NCCALCSIZE_PARAMS` escribible.
                let params = unsafe { &mut *(lparam as *mut NCCALCSIZE_PARAMS) };
                // SAFETY: `hwnd` es la ventana activa entregada por el despachador de mensajes.
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let dpi = if dpi == 0 { 96 } else { dpi };
                // SAFETY: `GetSystemMetricsForDpi` e `IsZoomed` solo consultan métricas del sistema y ventana.
                let (frame_x, frame_y, maximized) = unsafe {
                    (
                        GetSystemMetricsForDpi(SM_CXFRAME, dpi)
                            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi),
                        GetSystemMetricsForDpi(SM_CYFRAME, dpi)
                            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi),
                        IsZoomed(hwnd) != 0,
                    )
                };

                if maximized {
                    // Compensa el inset invisible de Windows al maximizar para que ningún borde
                    // ni botón quede recortado fuera del monitor.
                    params.rgrc[0].left += frame_x;
                    params.rgrc[0].right -= frame_x;
                    params.rgrc[0].top += frame_y;
                    params.rgrc[0].bottom -= frame_y;
                } else {
                    // Mantiene los bordes invisibles nativos de redimensionado en izquierda,
                    // derecha y abajo, pero extiende el área cliente hasta el borde superior.
                    params.rgrc[0].left += frame_x;
                    params.rgrc[0].right -= frame_x;
                    params.rgrc[0].bottom -= frame_y;
                }
                return 0;
            }
            WM_NCHITTEST => {
                // SAFETY: `state_ptr` es válido hasta `WM_NCDESTROY` y `hit_test` solo usa atómicos.
                let hit_test = unsafe { &(*state_ptr).hit_test };
                if let Some(hit) = resolve_hit_test(hwnd, lparam, hit_test) {
                    return hit;
                }
            }
            WM_DWMCOMPOSITIONCHANGED => {
                extend_dwm_frame(hwnd);
            }
            WM_NCDESTROY => {
                // SAFETY: `WM_NCDESTROY` es el último mensaje de la ventana. Se retira el subclass
                // antes de liberar `state_ptr` para evitar reentradas con puntero liberado.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(custom_subclass_proc), uid_subclass);
                    drop(Box::from_raw(state_ptr));
                    return DefSubclassProc(hwnd, msg, wparam, lparam);
                }
            }
            _ => {}
        }

        // SAFETY: Delegación estándar al siguiente procedimiento de la cadena de subclasses.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }));

    match result {
        Ok(lresult) => lresult,
        // SAFETY: Ante un pánico capturado en la frontera FFI, delegar a `DefSubclassProc` evita
        // abortar el proceso o dejar la ventana sin respuesta.
        Err(_) => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

fn resolve_hit_test(hwnd: HWND, lparam: LPARAM, hit_test: &TitlebarHitTest) -> Option<LRESULT> {
    let screen_x = i32::from((lparam & 0xFFFF) as i16);
    let screen_y = i32::from(((lparam >> 16) & 0xFFFF) as i16);

    let mut client_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: `client_rect` y `origin` son buffers válidos en pila y `hwnd` es la ventana activa.
    unsafe {
        if GetClientRect(hwnd, &raw mut client_rect) == 0 {
            return None;
        }
        if ClientToScreen(hwnd, &raw mut origin) == 0 {
            return None;
        }
    }

    let cx = screen_x - origin.x;
    let cy = screen_y - origin.y;
    let cw = client_rect.right;
    let ch = client_rect.bottom;
    // SAFETY: `hwnd` es la ventana activa recibida por el subclass.
    let maximized = unsafe { IsZoomed(hwnd) != 0 };
    let top_resize_px = hit_test.top_resize_px.load(Ordering::Relaxed);
    let corner_resize_px = hit_test.corner_resize_px.load(Ordering::Relaxed);

    // Esquinas superiores externas (cuando el cursor está en el borde invisible lateral cerca del tope).
    if !maximized && cy >= 0 && cy < corner_resize_px {
        if cx < 0 {
            return Some(HTTOPLEFT as LRESULT);
        }
        if cx >= cw {
            return Some(HTTOPRIGHT as LRESULT);
        }
    }

    // Fuera del área cliente: delega a Windows para HTLEFT, HTRIGHT, HTBOTTOM, etc.
    if cx < 0 || cx >= cw || cy < 0 || cy >= ch {
        return None;
    }

    // Borde superior y esquinas superiores de redimensionado (solo en modo normal).
    if !maximized && cy < top_resize_px {
        if cx < corner_resize_px {
            return Some(HTTOPLEFT as LRESULT);
        }
        if cx >= cw - corner_resize_px {
            return Some(HTTOPRIGHT as LRESULT);
        }
        return Some(HTTOP as LRESULT);
    }

    let titlebar_height_px = hit_test.titlebar_height_px.load(Ordering::Relaxed);
    if cy < titlebar_height_px {
        if hit_test.overlay_open.load(Ordering::Relaxed) {
            return Some(HTCLIENT as LRESULT);
        }

        let left_drag_end_px = hit_test.left_drag_end_px.load(Ordering::Relaxed);
        if cx < left_drag_end_px {
            return Some(HTCAPTION as LRESULT);
        }

        let tabs_end_px = hit_test.tabs_end_px.load(Ordering::Relaxed);
        let right_controls_start_px = hit_test.right_controls_start_px.load(Ordering::Relaxed);
        if cx >= tabs_end_px && cx < right_controls_start_px {
            return Some(HTCAPTION as LRESULT);
        }

        return Some(HTCLIENT as LRESULT);
    }

    Some(HTCLIENT as LRESULT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titlebar_hit_test_scales_metrics_and_clamps_minimums() {
        let hit_test = TitlebarHitTest::default();
        hit_test.update(TitlebarMetrics {
            pixels_per_point: 1.5,
            titlebar_height: 38.0,
            left_drag_end: 46.0,
            tabs_end: 300.0,
            right_controls_start: 1100.0,
            top_resize: 2.0,
            overlay_open: true,
        });

        assert_eq!(hit_test.titlebar_height_px.load(Ordering::Relaxed), 57);
        assert_eq!(hit_test.left_drag_end_px.load(Ordering::Relaxed), 69);
        assert_eq!(hit_test.tabs_end_px.load(Ordering::Relaxed), 450);
        assert_eq!(hit_test.right_controls_start_px.load(Ordering::Relaxed), 1650);
        assert_eq!(hit_test.top_resize_px.load(Ordering::Relaxed), 4);
        assert_eq!(hit_test.corner_resize_px.load(Ordering::Relaxed), 18);
        assert!(hit_test.overlay_open.load(Ordering::Relaxed));
    }
}
