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
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetSystemMetricsForDpi,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, HTCAPTION, HTCLIENT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsIconic,
    IsZoomed, MINMAXINFO, NCCALCSIZE_PARAMS, PostMessageW, SM_CXPADDEDBORDER, SM_CXSIZEFRAME,
    SM_CYSIZEFRAME, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, ShowWindow, WM_CLOSE, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED, WM_GETMINMAXINFO, WM_NCCALCSIZE, WM_NCDESTROY,
    WM_NCHITTEST,
};

/// Tamaño mínimo lógico de la ventana principal (escalado por DPI del monitor actual).
pub(crate) const MIN_WINDOW_WIDTH_LOGICAL: f32 = 480.0;
pub(crate) const MIN_WINDOW_HEIGHT_LOGICAL: f32 = 360.0;

/// Activa Per-Monitor V2 DPI Awareness antes de crear ventanas (complementa el manifiesto Win32).
pub(crate) fn enable_per_monitor_dpi_awareness() {
    // SAFETY: `SetProcessDpiAwarenessContext` acepta la constante predefinida de Win32
    // y devuelve 0 si el proceso ya tiene DPI awareness fijado por el manifiesto.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Escala el tamaño mínimo lógico de ventana al DPI del monitor actual.
pub(crate) fn compute_min_track_size(dpi: u32) -> POINT {
    let dpi = if dpi == 0 { 96 } else { dpi };
    let scale = f64::from(dpi) / 96.0;
    POINT {
        x: (f64::from(MIN_WINDOW_WIDTH_LOGICAL) * scale).round() as i32,
        y: (f64::from(MIN_WINDOW_HEIGHT_LOGICAL) * scale).round() as i32,
    }
}

/// Calcula `ptMaxPosition` y `ptMaxSize` relativos al monitor destino (`rcMonitor` y `rcWork`).
#[cfg(test)]
pub(crate) fn compute_max_bounds(rc_monitor: RECT, rc_work: RECT) -> (POINT, POINT) {
    let max_pos = POINT {
        x: rc_work.left - rc_monitor.left,
        y: rc_work.top - rc_monitor.top,
    };
    let max_size = POINT {
        x: (rc_work.right - rc_work.left).max(0),
        y: (rc_work.bottom - rc_work.top).max(0),
    };
    (max_pos, max_size)
}

/// Ajusta el rectángulo de área cliente en `WM_NCCALCSIZE` según estado maximizado y métricas DPI.
///
/// Cuando la ventana está maximizada y Windows incluye el marco invisible (`rect` sobresale de
/// `work_area`), se recorta exactamente `(frame_x, frame_y)`. Si `WM_GETMINMAXINFO` ya acotó la
/// ventana al área de trabajo exacta (`rect == work_area`), se evita un doble recorte.
pub(crate) fn compute_nccalcsize_rect(
    mut rect: RECT,
    frame_x: i32,
    frame_y: i32,
    maximized: bool,
    work_area: Option<RECT>,
) -> RECT {
    if maximized {
        if let Some(work) = work_area
            && rect.left == work.left
            && rect.top == work.top
            && rect.right == work.right
            && rect.bottom == work.bottom
        {
            return rect;
        }
        rect.left += frame_x;
        rect.right -= frame_x;
        rect.top += frame_y;
        rect.bottom -= frame_y;
    } else {
        rect.left += frame_x;
        rect.right -= frame_x;
        rect.bottom -= frame_y;
    }
    rect
}

/// Aplica únicamente el tamaño mínimo de arrastre escalado al DPI de la ventana, sin
/// alterar `ptMaxPosition`, `ptMaxSize` ni `ptMaxTrackSize` calculados por Windows/winit.
pub(crate) fn apply_min_track_size(mmi: &mut MINMAXINFO, dpi: u32) {
    mmi.ptMinTrackSize = compute_min_track_size(dpi);
}

fn intersect_rect_sizes(a: RECT, b: RECT) -> Option<(i64, i64)> {
    let left = i64::from(a.left.max(b.left));
    let top = i64::from(a.top.max(b.top));
    let right = i64::from(a.right.min(b.right));
    let bottom = i64::from(a.bottom.min(b.bottom));
    if right > left && bottom > top {
        Some((right - left, bottom - top))
    } else {
        None
    }
}

fn squared_distance_to_rect(x: i64, y: i64, rect: RECT) -> i128 {
    let left = i64::from(rect.left);
    let top = i64::from(rect.top);
    let right = i64::from(rect.right);
    let bottom = i64::from(rect.bottom);
    let dx = if x < left {
        left - x
    } else if x > right {
        x - right
    } else {
        0
    };
    let dy = if y < top {
        top - y
    } else if y > bottom {
        y - bottom
    } else {
        0
    };
    i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy)
}

/// Corrige una ventana fuera de pantalla o con la barra de título oculta llevándola al
/// monitor más cercano y acotando su tamaño al área de trabajo disponible.
pub(crate) fn sanitize_window_rect(
    window: RECT,
    work_areas: &[RECT],
    titlebar_h: i32,
) -> Option<RECT> {
    if work_areas.is_empty() {
        return None;
    }

    let titlebar_height = titlebar_h.max(16);
    let titlebar = RECT {
        left: window.left,
        top: window.top,
        right: window.right,
        bottom: window.top.saturating_add(titlebar_height),
    };
    let titlebar_visible = work_areas.iter().any(|work| {
        intersect_rect_sizes(titlebar, *work).is_some_and(|(width, height)| {
            width >= 48 && height >= i64::from(titlebar_height)
        })
    });
    if titlebar_visible {
        return None;
    }

    let center_x =
        (i64::from(window.left) + i64::from(window.right)) / 2;
    let center_y =
        (i64::from(window.top) + i64::from(window.bottom)) / 2;
    let work = work_areas
        .iter()
        .min_by_key(|work| squared_distance_to_rect(center_x, center_y, **work))
        .copied()?;

    let work_width = i64::from(work.right) - i64::from(work.left);
    let work_height = i64::from(work.bottom) - i64::from(work.top);
    let window_width = (i64::from(window.right) - i64::from(window.left)).max(0);
    let window_height = (i64::from(window.bottom) - i64::from(window.top)).max(0);
    let target_width = window_width.min(work_width.max(0));
    let target_height = window_height.min(work_height.max(0));

    let max_left = i64::from(work.right) - target_width;
    let max_top = i64::from(work.bottom) - target_height;
    let left = i64::from(window.left).clamp(i64::from(work.left), max_left.max(i64::from(work.left)));
    let top = i64::from(window.top).clamp(i64::from(work.top), max_top.max(i64::from(work.top)));

    let left = i32::try_from(left).ok()?;
    let top = i32::try_from(top).ok()?;
    let width = i32::try_from(target_width).ok()?;
    let height = i32::try_from(target_height).ok()?;
    Some(RECT {
        left,
        top,
        right: left.saturating_add(width),
        bottom: top.saturating_add(height),
    })
}

unsafe extern "system" fn enum_monitor_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    if lparam == 0 {
        return 1;
    }
    // SAFETY: `lparam` apunta al `Vec<RECT>` vivo durante toda la llamada a `EnumDisplayMonitors`.
    let work_areas = unsafe { &mut *(lparam as *mut Vec<RECT>) };
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    // SAFETY: `monitor` es un HMONITOR válido entregado por Windows e `info` es un búfer escribible.
    if unsafe { GetMonitorInfoW(monitor, &raw mut info) } != 0 {
        work_areas.push(info.rcWork);
    }
    1
}

fn collect_work_areas(hwnd: HWND) -> Vec<RECT> {
    let mut work_areas = Vec::new();
    // SAFETY: `lparam` apunta a `work_areas`, que permanece vivo y sin préstamos activos
    // durante la llamada síncrona a `EnumDisplayMonitors`.
    unsafe {
        let _ = EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_monitor_proc),
            (&raw mut work_areas) as LPARAM,
        );
    }
    if work_areas.is_empty()
        && let Some((_, work)) = monitor_rects(hwnd)
    {
        work_areas.push(work);
    }
    work_areas
}

/// Recupera la ventana si quedó fuera de todos los monitores o con la barra de título oculta.
fn ensure_window_on_screen(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: `hwnd` es la ventana activa; `IsIconic` y `GetWindowRect` solo consultan su estado
    // y geometría en un `RECT` de pila válido.
    let window_rect = unsafe {
        if IsIconic(hwnd) != 0 {
            return;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &raw mut rect) == 0 {
            return;
        }
        rect
    };

    let work_areas = collect_work_areas(hwnd);
    // SAFETY: `GetDpiForWindow` solo consulta el DPI de la ventana.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let dpi = if dpi == 0 { 96 } else { dpi };
    let titlebar_h = ((38.0 * f64::from(dpi) / 96.0).round() as i32).max(16);
    let Some(target) = sanitize_window_rect(window_rect, &work_areas, titlebar_h) else {
        return;
    };

    // SAFETY: `hwnd` es una ventana válida y `target` contiene coordenadas y tamaño acotados.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            target.left,
            target.top,
            target.right.saturating_sub(target.left),
            target.bottom.saturating_sub(target.top),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn monitor_rects(hwnd: HWND) -> Option<(RECT, RECT)> {
    // SAFETY: `MonitorFromWindow` y `GetMonitorInfoW` solo consultan geometría del monitor actual.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..std::mem::zeroed()
        };
        if GetMonitorInfoW(monitor, &raw mut info) == 0 {
            return None;
        }
        Some((info.rcMonitor, info.rcWork))
    }
}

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

    ensure_window_on_screen(hwnd);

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
                if lparam == 0 {
                    return 0;
                }
                // SAFETY: `lparam` apunta a un `NCCALCSIZE_PARAMS` escribible.
                let params_ptr = lparam as *mut NCCALCSIZE_PARAMS;
                // SAFETY: `hwnd` es la ventana activa y `IsZoomed` solo consulta su estado.
                let maximized = unsafe { IsZoomed(hwnd) != 0 };
                if !maximized {
                    // SAFETY: `params_ptr` es válido; se conserva el borde superior
                    // extendido mientras Windows/DWM calcula los bordes invisibles laterales.
                    let original_top = unsafe { (*params_ptr).rgrc[0].top };
                    // SAFETY: Delegación estándar para que el Shell/uDWM calcule el marco
                    // no cliente exacto del monitor/DPI actuales.
                    unsafe {
                        let _ = DefSubclassProc(hwnd, msg, wparam, lparam);
                    }
                    // SAFETY: El puntero sigue siendo válido tras `DefSubclassProc`; se restaura
                    // el borde superior de 1 px extendido sobre el cliente.
                    unsafe {
                        (*params_ptr).rgrc[0].top = original_top;
                    }
                    return 0;
                }

                // SAFETY: `hwnd` es la ventana activa del mensaje.
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let dpi = if dpi == 0 { 96 } else { dpi };
                // SAFETY: `GetSystemMetricsForDpi` solo consulta métricas del sistema.
                let (frame_x, frame_y) = unsafe {
                    (
                        GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi)
                            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi),
                        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
                            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi),
                    )
                };
                // SAFETY: `params_ptr` es válido durante todo el mensaje.
                let rect = unsafe { (*params_ptr).rgrc[0] };
                let adjusted =
                    compute_nccalcsize_rect(rect, frame_x, frame_y, true, None);
                // SAFETY: `params_ptr` es válido y se escribe el rectángulo cliente calculado.
                unsafe {
                    (*params_ptr).rgrc[0] = adjusted;
                }
                return 0;
            }
            WM_GETMINMAXINFO if lparam != 0 => {
                // SAFETY: Delegamos primero a `winit`/Win32 y después ajustamos con el DPI actual.
                let lresult = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
                // SAFETY: Para `WM_GETMINMAXINFO` con `lparam != 0`, Windows entrega un `MINMAXINFO` escribible.
                let mmi = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                // SAFETY: `hwnd` es la ventana activa del mensaje.
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                apply_min_track_size(mmi, dpi);
                return lresult;
            }
            WM_DPICHANGED => {
                // SAFETY: Delega directamente a `winit`/eframe sin `SetWindowPos` adicional para
                // no competir con su manejo del rectángulo sugerido en `lParam`.
                return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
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
            WM_DISPLAYCHANGE => {
                ensure_window_on_screen(hwnd);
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

    #[test]
    fn min_track_size_scales_with_per_monitor_dpi() {
        let at_96 = compute_min_track_size(96);
        assert_eq!((at_96.x, at_96.y), (480, 360));

        let at_120 = compute_min_track_size(120);
        assert_eq!((at_120.x, at_120.y), (600, 450));

        let at_144 = compute_min_track_size(144);
        assert_eq!((at_144.x, at_144.y), (720, 540));

        // DPI 0 cae a 96 DPI de forma segura.
        let at_zero = compute_min_track_size(0);
        assert_eq!((at_zero.x, at_zero.y), (480, 360));
    }

    #[test]
    fn max_bounds_use_relative_coordinates_for_offset_secondary_monitors() {
        // Monitor secundario a la izquierda del primario con barra de tareas a la izquierda (60 px).
        let rc_monitor = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let rc_work = RECT {
            left: -1860,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let (pos, size) = compute_max_bounds(rc_monitor, rc_work);
        assert_eq!((pos.x, pos.y), (60, 0));
        assert_eq!((size.x, size.y), (1860, 1080));

        // Monitor secundario encima con barra de tareas inferior (48 px).
        let rc_monitor_top = RECT {
            left: 200,
            top: -1440,
            right: 2760,
            bottom: 0,
        };
        let rc_work_top = RECT {
            left: 200,
            top: -1440,
            right: 2760,
            bottom: -48,
        };
        let (pos, size) = compute_max_bounds(rc_monitor_top, rc_work_top);
        assert_eq!((pos.x, pos.y), (0, 0));
        assert_eq!((size.x, size.y), (2560, 1392));
    }

    #[test]
    fn nccalcsize_insets_maximized_overhang_at_96_and_144_dpi_without_double_insetting() {
        // Maximizada con overhang en monitor secundario a 144 DPI (frame_x = frame_y = 12).
        let work = RECT {
            left: 1920,
            top: 0,
            right: 4480,
            bottom: 1380,
        };
        let overhang = RECT {
            left: 1908,
            top: -12,
            right: 4492,
            bottom: 1392,
        };
        let adjusted = compute_nccalcsize_rect(overhang, 12, 12, true, Some(work));
        assert_eq!(
            (adjusted.left, adjusted.top, adjusted.right, adjusted.bottom),
            (work.left, work.top, work.right, work.bottom)
        );

        // Maximizada ya acotada al área de trabajo exacta por WM_GETMINMAXINFO: no recorta dos veces.
        let exact = compute_nccalcsize_rect(work, 12, 12, true, Some(work));
        assert_eq!(
            (exact.left, exact.top, exact.right, exact.bottom),
            (work.left, work.top, work.right, work.bottom)
        );

        // Ventana normal a 96 DPI (frame_x = frame_y = 8): conserva borde superior extendido.
        let normal = RECT {
            left: 100,
            top: 100,
            right: 600,
            bottom: 500,
        };
        let normal_adjusted = compute_nccalcsize_rect(normal, 8, 8, false, None);
        assert_eq!(
            (
                normal_adjusted.left,
                normal_adjusted.top,
                normal_adjusted.right,
                normal_adjusted.bottom
            ),
            (108, 100, 592, 492)
        );
    }

    #[test]
    fn nccalcsize_rect_handles_96_and_144_dpi_maximized_and_normal() {
        let frame = RECT {
            left: 10,
            top: 20,
            right: 1010,
            bottom: 720,
        };

        // 96 DPI: marco invisible de 8 px (SM_CXSIZEFRAME + SM_CXPADDEDBORDER).
        let maximized_96 = compute_nccalcsize_rect(frame, 8, 8, true, None);
        assert_eq!(
            (
                maximized_96.left,
                maximized_96.top,
                maximized_96.right,
                maximized_96.bottom
            ),
            (18, 28, 1002, 712)
        );
        let normal_96 = compute_nccalcsize_rect(frame, 8, 8, false, None);
        assert_eq!(
            (
                normal_96.left,
                normal_96.top,
                normal_96.right,
                normal_96.bottom
            ),
            (18, 20, 1002, 712)
        );

        // 144 DPI: marco invisible de 12 px.
        let maximized_144 = compute_nccalcsize_rect(frame, 12, 12, true, None);
        assert_eq!(
            (
                maximized_144.left,
                maximized_144.top,
                maximized_144.right,
                maximized_144.bottom
            ),
            (22, 32, 998, 708)
        );
        let normal_144 = compute_nccalcsize_rect(frame, 12, 12, false, None);
        assert_eq!(
            (
                normal_144.left,
                normal_144.top,
                normal_144.right,
                normal_144.bottom
            ),
            (22, 20, 998, 708)
        );
    }

    #[test]
    fn apply_min_track_size_only_changes_min_track_size() {
        let mut mmi = MINMAXINFO {
            ptReserved: POINT { x: 1, y: 2 },
            ptMaxSize: POINT { x: 1920, y: 1040 },
            ptMaxPosition: POINT { x: -8, y: -8 },
            ptMinTrackSize: POINT { x: 100, y: 120 },
            ptMaxTrackSize: POINT { x: 3000, y: 2000 },
        };

        apply_min_track_size(&mut mmi, 144);

        let expected_min = compute_min_track_size(144);
        assert_eq!((mmi.ptMinTrackSize.x, mmi.ptMinTrackSize.y), (expected_min.x, expected_min.y));
        assert_eq!((mmi.ptReserved.x, mmi.ptReserved.y), (1, 2));
        assert_eq!((mmi.ptMaxSize.x, mmi.ptMaxSize.y), (1920, 1040));
        assert_eq!((mmi.ptMaxPosition.x, mmi.ptMaxPosition.y), (-8, -8));
        assert_eq!((mmi.ptMaxTrackSize.x, mmi.ptMaxTrackSize.y), (3000, 2000));
    }

    #[test]
    fn sanitize_window_rect_keeps_visible_window_untouched() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let window = RECT {
            left: 100,
            top: 100,
            right: 900,
            bottom: 700,
        };
        assert!(sanitize_window_rect(window, &[work], 32).is_none());
    }

    #[test]
    fn sanitize_window_rect_moves_fully_offscreen_window_to_nearest_monitor() {
        let work_left = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let work_right = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1040,
        };
        let offscreen = RECT {
            left: 5000,
            top: 100,
            right: 5800,
            bottom: 700,
        };

        let target = sanitize_window_rect(offscreen, &[work_left, work_right], 32)
            .expect("la ventana fuera de pantalla debe reubicarse");
        assert_eq!(target.left, 3040);
        assert_eq!(target.top, 100);
        assert_eq!(target.right, 3840);
        assert_eq!(target.bottom, 700);
        assert!(target.left >= work_right.left && target.right <= work_right.right);
    }

    #[test]
    fn sanitize_window_rect_relocates_titlebar_above_work_area() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let above = RECT {
            left: 120,
            top: -40,
            right: 920,
            bottom: 660,
        };

        let target = sanitize_window_rect(above, &[work], 32)
            .expect("la barra de título fuera de pantalla debe reubicarse");
        assert_eq!(target.left, 120);
        assert_eq!(target.top, 0);
        assert_eq!(target.right, 920);
        assert_eq!(target.bottom, 700);
    }

    #[test]
    fn sanitize_window_rect_clamps_window_larger_than_work_area() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let huge = RECT {
            left: -100,
            top: -100,
            right: 3000,
            bottom: 2000,
        };

        let target = sanitize_window_rect(huge, &[work], 32)
            .expect("la ventana demasiado grande debe acotarse al área de trabajo");
        assert_eq!(
            (target.left, target.top, target.right, target.bottom),
            (0, 0, 1920, 1040)
        );
        assert!(sanitize_window_rect(huge, &[], 32).is_none());
    }
}
