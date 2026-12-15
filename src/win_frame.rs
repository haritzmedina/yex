//! Marco de ventana nativo de Windows 11 con barra de título unificada.
//!
//! Usa subclass Win32 (`WM_NCCALCSIZE` + `WM_NCHITTEST`) junto con DWM
//! (`DWMWA_WINDOW_CORNER_PREFERENCE`, `DwmExtendFrameIntoClientArea` y
//! `DWMWA_USE_IMMERSIVE_DARK_MODE`) para conservar esquinas redondeadas, sombra
//! nativa, redimensionado desde todos los bordes, Aero Snap y compensación del
//! marco invisible al maximizar, con 0 I/O y 0% CPU en reposo.

use std::ffi::c_void;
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
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, GWLP_WNDPROC, GetClientRect, GetPropW, HTCAPTION, HTCLIENT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, IsZoomed, NCCALCSIZE_PARAMS, PostMessageW, RemovePropW, SM_CXFRAME,
    SM_CXPADDEDBORDER, SM_CYFRAME, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetPropW, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WM_CLOSE, WM_DWMCOMPOSITIONCHANGED, WM_NCCALCSIZE, WM_NCDESTROY,
    WM_NCHITTEST, WNDPROC,
};

/// Nombre UTF-16 de la propiedad Win32 que almacena el estado del subclass.
const SUBCLASS_PROP: &[u16] = &[
    b'Y' as u16,
    b'e' as u16,
    b'x' as u16,
    b'F' as u16,
    b'r' as u16,
    b'a' as u16,
    b'm' as u16,
    b'e' as u16,
    0,
];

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
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update(
        &self,
        pixels_per_point: f32,
        titlebar_height: f32,
        left_drag_end: f32,
        tabs_end: f32,
        right_controls_start: f32,
        top_resize: f32,
        overlay_open: bool,
    ) {
        let scale = pixels_per_point.max(0.5);
        self.titlebar_height_px
            .store((titlebar_height * scale).round() as i32, Ordering::Relaxed);
        self.left_drag_end_px
            .store((left_drag_end * scale).round() as i32, Ordering::Relaxed);
        self.tabs_end_px
            .store((tabs_end * scale).round() as i32, Ordering::Relaxed);
        self.right_controls_start_px.store(
            (right_controls_start * scale).round() as i32,
            Ordering::Relaxed,
        );
        self.top_resize_px
            .store((top_resize * scale).round().max(4.0) as i32, Ordering::Relaxed);
        self.corner_resize_px
            .store((12.0 * scale).round().max(8.0) as i32, Ordering::Relaxed);
        self.overlay_open.store(overlay_open, Ordering::Relaxed);
    }
}

struct SubclassState {
    orig_wndproc: WNDPROC,
    #[cfg(feature = "hidden-qa")]
    ctx: eframe::egui::Context,
    hit_test: Arc<TitlebarHitTest>,
}

/// Instala el subclass Win32 y configura DWM para la ventana principal.
pub(crate) fn install(#[cfg(feature = "hidden-qa")] ctx: &eframe::egui::Context, hwnd_raw: isize, dark_mode: bool) -> Option<Arc<TitlebarHitTest>> {
    if hwnd_raw == 0 {
        return None;
    }
    let hwnd = hwnd_raw as HWND;
    let hit_test = Arc::new(TitlebarHitTest::default());

    unsafe {
        // Esquinas redondeadas nativas de Windows 11.
        let corner_pref = DWMWCP_ROUND as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const corner_pref).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
    }

    apply_dark_mode(hwnd_raw, dark_mode);
    extend_dwm_frame(hwnd);

    let state = Box::new(SubclassState {
        orig_wndproc: None,
        #[cfg(feature = "hidden-qa")]
        ctx: ctx.clone(),
        hit_test: Arc::clone(&hit_test),
    });
    let state_ptr = Box::into_raw(state);

    unsafe {
        if SetPropW(hwnd, SUBCLASS_PROP.as_ptr(), state_ptr.cast::<c_void>()) == 0 {
            drop(Box::from_raw(state_ptr));
            return None;
        }

        let prev = SetWindowLongPtrW(
            hwnd,
            GWLP_WNDPROC,
            custom_wndproc as *const () as usize as isize,
        );
        if prev == 0 {
            let _ = RemovePropW(hwnd, SUBCLASS_PROP.as_ptr());
            drop(Box::from_raw(state_ptr));
            return None;
        }

        (*state_ptr).orig_wndproc = Some(std::mem::transmute::<
            isize,
            unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        >(prev));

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
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const enabled).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub(crate) fn is_maximized(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    unsafe { IsZoomed(hwnd_raw as HWND) != 0 }
}

pub(crate) fn minimize(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd_raw as HWND, SW_MINIMIZE);
    }
}

pub(crate) fn toggle_maximize(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = hwnd_raw as HWND;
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
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &raw const margins);
    }
}

unsafe extern "system" fn custom_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetPropW(hwnd, SUBCLASS_PROP.as_ptr()) }.cast::<SubclassState>();
    if state_ptr.is_null() {
        return 0;
    }
    let orig_wndproc = unsafe { (*state_ptr).orig_wndproc };

    #[cfg(feature = "hidden-qa")]
    if msg == crate::hidden_qa::MESSAGE && crate::hidden_qa::enqueue(wparam, lparam) {
        unsafe { &*state_ptr }.ctx.request_repaint();
        return 0;
    }

    match msg {
        WM_NCCALCSIZE if wparam != 0 => {
            let params = unsafe { &mut *(lparam as *mut NCCALCSIZE_PARAMS) };
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            let dpi = if dpi == 0 { 96 } else { dpi };
            let frame_x = unsafe {
                GetSystemMetricsForDpi(SM_CXFRAME, dpi)
                    + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
            };
            let frame_y = unsafe {
                GetSystemMetricsForDpi(SM_CYFRAME, dpi)
                    + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
            };
            let maximized = unsafe { IsZoomed(hwnd) != 0 };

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
            let hit_test = unsafe { &(*state_ptr).hit_test };
            if let Some(hit) = resolve_hit_test(hwnd, lparam, hit_test) {
                return hit;
            }
        }
        WM_DWMCOMPOSITIONCHANGED => {
            extend_dwm_frame(hwnd);
        }
        WM_NCDESTROY => {
            unsafe {
                let _ = RemovePropW(hwnd, SUBCLASS_PROP.as_ptr());
                if let Some(orig) = orig_wndproc {
                    let _ = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig as usize as isize);
                }
                drop(Box::from_raw(state_ptr));
            }
            return unsafe { CallWindowProcW(orig_wndproc, hwnd, msg, wparam, lparam) };
        }
        _ => {}
    }

    unsafe { CallWindowProcW(orig_wndproc, hwnd, msg, wparam, lparam) }
}

fn resolve_hit_test(hwnd: HWND, lparam: LPARAM, hit_test: &TitlebarHitTest) -> Option<LRESULT> {
    let screen_x = (lparam & 0xFFFF) as i16 as i32;
    let screen_y = ((lparam >> 16) & 0xFFFF) as i16 as i32;

    let mut client_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut origin = POINT { x: 0, y: 0 };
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
