//! Arrastrar y soltar nativo de Windows mediante OLE (`IDropSource`, `IDropTarget`,
//! `IDropTargetHelper`, `IDragSourceHelper`) y estado compartido de zonas de destino.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui;
use windows::core::{implement, BOOL, HRESULT, Interface, Ref};
use windows::Win32::Foundation::{
    COLORREF, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND, POINT,
    POINTL, S_OK, SIZE,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
    HBITMAP, HGDIOBJ, ScreenToClient,
};
use windows::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream;
use windows::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, DVASPECT_CONTENT, FORMATETC, IDataObject, IStream, STGMEDIUM, TYMED_HGLOBAL,
    TYMED_ISTREAM,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE, DoDragDrop,
    IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, RegisterDragDrop,
    ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{
    MK_CONTROL, MK_LBUTTON, MK_RBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS,
};
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, DragQueryFileW, HDROP, IDragSourceHelper, IDropTargetHelper, SHDRAGIMAGE,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXDRAG, SM_CYDRAG};

use crate::fs_ops::FsMessage;
use crate::util::{path_is_within, same_path, same_volume};

const BADGE_WIDTH: i32 = 72;
const BADGE_HEIGHT: i32 = 52;
const MIN_DRAG_THRESHOLD_PX: i32 = 4;
const PILL_HEIGHT: i32 = 18;
const GLYPH_SCALE: i32 = 2;
const GLYPH_WIDTH: i32 = 5;
const GLYPH_HEIGHT: i32 = 7;
const GLYPH_GAP: i32 = 1;
const MAX_HDROP_FILES: u32 = 100_000;
/// Clave de color magenta puro (B=0xFF, G=0x00, R=0xFF) imposible en la paleta BGRA.
pub(crate) const DRAG_BADGE_COLOR_KEY: u32 = 0x00FF_00FF;

const fn rgba_to_bgra(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [b, g, r, a]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ResolvedDropEffect {
    #[default]
    None,
    Copy,
    Move,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DropTargetKind {
    Folder(PathBuf),
    Background(PathBuf),
    Breadcrumb(PathBuf),
    SidebarFolder(PathBuf),
    SidebarTrash,
    Tab { index: usize, is_active: bool },
}

#[derive(Clone, Debug)]
pub(crate) struct DropZone {
    pub(crate) rect: egui::Rect,
    pub(crate) kind: DropTargetKind,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DragHoverSnapshot {
    pub(crate) hovered_rect: Option<egui::Rect>,
    pub(crate) hovered_kind: Option<DropTargetKind>,
    pub(crate) effect: ResolvedDropEffect,
}

/// Flujo COM serializado para transferir un `IDataObject` de origen virtual a un hilo worker.
pub(crate) struct MarshaledDataObject {
    stream: Option<IStream>,
}

impl MarshaledDataObject {
    fn marshal(data_object: &IDataObject) -> Result<Self, String> {
        // SAFETY: `data_object` es un IDataObject COM válido y `IDataObject::IID` es un GUID
        // estático; la llamada devuelve un IStream con referencia propia.
        let stream =
            unsafe { CoMarshalInterThreadInterfaceInStream(&IDataObject::IID, data_object) }
                .map_err(|err| {
                    format!("No se pudo serializar el objeto COM para el hilo worker: {err}")
                })?;
        Ok(Self {
            stream: Some(stream),
        })
    }
}

impl Drop for MarshaledDataObject {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            drop(stream);
        }
    }
}

// SAFETY: El IStream devuelto por CoMarshalInterThreadInterfaceInStream es un flujo COM
// serializado para transferirse entre apartamentos; el valor se mueve en exclusiva al hilo
// worker, que lo deserializa con CoGetInterfaceAndReleaseStream en un STA propio.
unsafe impl Send for MarshaledDataObject {}

pub(crate) enum PendingDrop {
    Files {
        paths: Vec<PathBuf>,
        target_dir: PathBuf,
        copy: bool,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
    Virtual {
        marshaled: MarshaledDataObject,
        target_dir: PathBuf,
    },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SpringLoadedTabTracker {
    hovered: Option<usize>,
    started_at: Option<Instant>,
    fired: bool,
}

impl SpringLoadedTabTracker {
    pub(crate) const SPRING_LOAD_DELAY: Duration = Duration::from_millis(500);

    pub(crate) fn update(
        &mut self,
        hovered_inactive_tab: Option<usize>,
        now: Instant,
    ) -> Option<usize> {
        let Some(tab) = hovered_inactive_tab else {
            self.reset();
            return None;
        };

        if self.hovered != Some(tab) {
            self.hovered = Some(tab);
            self.started_at = Some(now);
            self.fired = false;
            return None;
        }

        if self.fired {
            return None;
        }

        let Some(started_at) = self.started_at else {
            self.started_at = Some(now);
            return None;
        };

        if now.saturating_duration_since(started_at) >= Self::SPRING_LOAD_DELAY {
            self.fired = true;
            Some(tab)
        } else {
            None
        }
    }

    pub(crate) fn remaining(&self, now: Instant) -> Option<Duration> {
        if self.fired {
            return None;
        }
        let started_at = self.started_at?;
        let elapsed = now.saturating_duration_since(started_at);
        Some(Self::SPRING_LOAD_DELAY.saturating_sub(elapsed))
    }

    pub(crate) fn reset(&mut self) {
        self.hovered = None;
        self.started_at = None;
        self.fired = false;
    }
}

pub(crate) struct DropTargetState {
    zones: Vec<DropZone>,
    pixels_per_point: f32,
    hovered_rect: Option<egui::Rect>,
    hovered_kind: Option<DropTargetKind>,
    effect: ResolvedDropEffect,
    dragging_over: bool,
    pending_drops: Vec<PendingDrop>,
    spring_hover_tab: Option<usize>,
    spring_ready_tab: Option<usize>,
    spring_tracker: SpringLoadedTabTracker,
}

impl Default for DropTargetState {
    fn default() -> Self {
        Self {
            zones: Vec::new(),
            pixels_per_point: 1.0,
            hovered_rect: None,
            hovered_kind: None,
            effect: ResolvedDropEffect::None,
            dragging_over: false,
            pending_drops: Vec::new(),
            spring_hover_tab: None,
            spring_ready_tab: None,
            spring_tracker: SpringLoadedTabTracker::default(),
        }
    }
}

impl DropTargetState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn begin_frame(&mut self, pixels_per_point: f32) {
        self.pixels_per_point = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        self.zones.clear();
    }

    pub(crate) fn register_zone(&mut self, rect: egui::Rect, kind: DropTargetKind) {
        self.zones.push(DropZone { rect, kind });
    }

    pub(crate) fn hover_snapshot(&self) -> DragHoverSnapshot {
        DragHoverSnapshot {
            hovered_rect: self.hovered_rect,
            hovered_kind: self.hovered_kind.clone(),
            effect: self.effect,
        }
    }

    pub(crate) fn drain_drops(&mut self) -> Vec<PendingDrop> {
        std::mem::take(&mut self.pending_drops)
    }

    pub(crate) fn take_spring_loaded_tab(
        &mut self,
        now: Instant,
    ) -> (Option<usize>, Option<Duration>) {
        if let Some(tab) = self.spring_ready_tab.take() {
            return (Some(tab), self.spring_tracker.remaining(now));
        }
        let fired = self.spring_tracker.update(self.spring_hover_tab, now);
        (fired, self.spring_tracker.remaining(now))
    }

    #[cfg(test)]
    pub(crate) fn is_dragging_over(&self) -> bool {
        self.dragging_over
    }

    fn hit_test(&self, position: egui::Pos2) -> Option<DropZone> {
        let mut best: Option<(u8, usize, DropZone)> = None;
        for (index, zone) in self.zones.iter().enumerate() {
            if !zone.rect.contains(position) {
                continue;
            }
            let priority = drop_zone_priority(&zone.kind);
            let replace = match &best {
                None => true,
                Some((best_priority, best_index, _)) => {
                    priority > *best_priority
                        || (priority == *best_priority && index >= *best_index)
                }
            };
            if replace {
                best = Some((priority, index, zone.clone()));
            }
        }
        best.map(|(_, _, zone)| zone)
    }

    fn target_dir_for_kind(&self, kind: &DropTargetKind) -> Option<PathBuf> {
        match kind {
            DropTargetKind::Folder(path)
            | DropTargetKind::Background(path)
            | DropTargetKind::Breadcrumb(path)
            | DropTargetKind::SidebarFolder(path) => Some(path.clone()),
            DropTargetKind::SidebarTrash => None,
            DropTargetKind::Tab { .. } => self.zones.iter().rev().find_map(|zone| match &zone.kind {
                DropTargetKind::Background(path) => Some(path.clone()),
                _ => None,
            }),
        }
    }

    fn effect_for_kind(
        &self,
        kind: &DropTargetKind,
        sources: &[PathBuf],
        is_virtual: bool,
        ctrl: bool,
        shift: bool,
    ) -> ResolvedDropEffect {
        match kind {
            DropTargetKind::SidebarTrash => {
                if is_virtual || sources.is_empty() {
                    ResolvedDropEffect::None
                } else {
                    ResolvedDropEffect::Move
                }
            }
            _ => match self.target_dir_for_kind(kind) {
                Some(target_dir) => {
                    resolve_drop_effect(sources, is_virtual, &target_dir, ctrl, shift, true, true)
                }
                None => ResolvedDropEffect::None,
            },
        }
    }

    fn update_hover(
        &mut self,
        position: egui::Pos2,
        sources: &[PathBuf],
        is_virtual: bool,
        ctrl: bool,
        shift: bool,
        now: Instant,
    ) -> (DragHoverSnapshot, Option<Duration>, bool) {
        let previous = self.hover_snapshot();
        let previous_dragging = self.dragging_over;
        let zone = self.hit_test(position);
        let effect = match &zone {
            Some(zone) => self.effect_for_kind(&zone.kind, sources, is_virtual, ctrl, shift),
            None => ResolvedDropEffect::None,
        };
        self.dragging_over = true;
        self.hovered_rect = zone.as_ref().map(|zone| zone.rect);
        self.hovered_kind = zone.map(|zone| zone.kind);
        self.effect = effect;

        let inactive_tab = match &self.hovered_kind {
            Some(DropTargetKind::Tab {
                index,
                is_active: false,
            }) => Some(*index),
            _ => None,
        };
        if inactive_tab != self.spring_hover_tab {
            self.spring_hover_tab = inactive_tab;
            self.spring_ready_tab = None;
        }
        if let Some(tab) = self.spring_tracker.update(inactive_tab, now) {
            self.spring_ready_tab = Some(tab);
        }
        let remaining = self.spring_tracker.remaining(now);

        let current = self.hover_snapshot();
        let changed = !previous_dragging
            || previous.hovered_rect != current.hovered_rect
            || previous.hovered_kind != current.hovered_kind
            || previous.effect != current.effect;
        (current, remaining, changed)
    }

    fn clear_hover(&mut self) -> bool {
        let was_active = self.dragging_over
            || self.hovered_rect.is_some()
            || self.hovered_kind.is_some()
            || self.effect != ResolvedDropEffect::None;
        self.hovered_rect = None;
        self.hovered_kind = None;
        self.effect = ResolvedDropEffect::None;
        self.dragging_over = false;
        self.spring_hover_tab = None;
        self.spring_ready_tab = None;
        self.spring_tracker.reset();
        was_active
    }
}

fn drop_zone_priority(kind: &DropTargetKind) -> u8 {
    match kind {
        DropTargetKind::Background(_) => 0,
        DropTargetKind::Folder(_) => 1,
        DropTargetKind::Breadcrumb(_) | DropTargetKind::SidebarFolder(_) => 2,
        DropTargetKind::SidebarTrash | DropTargetKind::Tab { .. } => 3,
    }
}

pub(crate) fn resolve_drop_effect(
    sources: &[PathBuf],
    is_virtual: bool,
    target_dir: &Path,
    ctrl: bool,
    shift: bool,
    allowed_copy: bool,
    allowed_move: bool,
) -> ResolvedDropEffect {
    if sources
        .iter()
        .any(|source| same_path(source, target_dir) || path_is_within(target_dir, source))
    {
        return ResolvedDropEffect::None;
    }

    if !is_virtual
        && !ctrl
        && !sources.is_empty()
        && sources.iter().all(|source| {
            source
                .parent()
                .is_some_and(|parent| same_path(parent, target_dir))
        })
    {
        return ResolvedDropEffect::None;
    }

    if ctrl && allowed_copy {
        return ResolvedDropEffect::Copy;
    }

    if shift && !is_virtual && allowed_move {
        return ResolvedDropEffect::Move;
    }

    if is_virtual {
        return if allowed_copy {
            ResolvedDropEffect::Copy
        } else {
            ResolvedDropEffect::None
        };
    }

    if !sources.is_empty()
        && sources
            .iter()
            .all(|source| same_volume(source, target_dir))
        && allowed_move
    {
        return ResolvedDropEffect::Move;
    }

    if allowed_copy {
        ResolvedDropEffect::Copy
    } else {
        ResolvedDropEffect::None
    }
}

pub(crate) struct OwnedHbitmap(Option<HBITMAP>);

impl OwnedHbitmap {
    fn handle(&self) -> Option<HBITMAP> {
        self.0.as_ref().map(|bitmap| HBITMAP(bitmap.0))
    }

    pub(crate) fn disarm(&mut self) -> HBITMAP {
        self.0
            .take()
            .unwrap_or(HBITMAP(std::ptr::null_mut()))
    }
}

impl Drop for OwnedHbitmap {
    fn drop(&mut self) {
        if let Some(bitmap) = self.0.take()
            && !bitmap.is_invalid()
        {
            // SAFETY: `bitmap` fue creado con CreateDIBSection y pertenece en exclusiva a esta guarda.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
            }
        }
    }
}

struct BadgePalette {
    shadow: [u8; 4],
    pill_shadow: [u8; 4],
    pill_outline: [u8; 4],
    pill_border: [u8; 4],
    page_back: [u8; 4],
    page_back_border: [u8; 4],
    page_mid: [u8; 4],
    page_mid_border: [u8; 4],
    page_front: [u8; 4],
    page_border: [u8; 4],
    page_line: [u8; 4],
    accent_line: [u8; 4],
    accent: [u8; 4],
    text: [u8; 4],
}

fn badge_palette(dark_mode: bool) -> BadgePalette {
    if dark_mode {
        BadgePalette {
            shadow: rgba_to_bgra(0, 0, 0, 85),
            pill_shadow: rgba_to_bgra(0, 0, 0, 105),
            pill_outline: rgba_to_bgra(15, 23, 42, 255),
            pill_border: rgba_to_bgra(255, 255, 255, 255),
            page_back: rgba_to_bgra(33, 37, 46, 245),
            page_back_border: rgba_to_bgra(58, 65, 80, 255),
            page_mid: rgba_to_bgra(47, 53, 65, 255),
            page_mid_border: rgba_to_bgra(78, 87, 104, 255),
            page_front: rgba_to_bgra(62, 69, 84, 255),
            page_border: rgba_to_bgra(107, 118, 138, 255),
            page_line: rgba_to_bgra(135, 148, 170, 255),
            accent_line: rgba_to_bgra(92, 155, 255, 255),
            accent: rgba_to_bgra(0x25, 0x63, 0xEB, 0xFF),
            text: rgba_to_bgra(255, 255, 255, 255),
        }
    } else {
        BadgePalette {
            shadow: rgba_to_bgra(15, 23, 42, 55),
            pill_shadow: rgba_to_bgra(15, 23, 42, 50),
            pill_outline: rgba_to_bgra(15, 23, 42, 255),
            pill_border: rgba_to_bgra(255, 255, 255, 255),
            page_back: rgba_to_bgra(211, 219, 232, 245),
            page_back_border: rgba_to_bgra(176, 186, 202, 255),
            page_mid: rgba_to_bgra(236, 241, 248, 255),
            page_mid_border: rgba_to_bgra(190, 199, 214, 255),
            page_front: rgba_to_bgra(255, 255, 255, 255),
            page_border: rgba_to_bgra(164, 175, 193, 255),
            page_line: rgba_to_bgra(167, 178, 194, 255),
            accent_line: rgba_to_bgra(47, 125, 246, 255),
            accent: rgba_to_bgra(0x25, 0x63, 0xEB, 0xFF),
            text: rgba_to_bgra(255, 255, 255, 255),
        }
    }
}

struct BadgeCanvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl BadgeCanvas {
    fn new(width: i32, height: i32) -> Self {
        let width = usize::try_from(width.max(0)).unwrap_or(0);
        let height = usize::try_from(height.max(0)).unwrap_or(0);
        let len = width.saturating_mul(height).saturating_mul(4);
        Self {
            width,
            height,
            pixels: vec![0u8; len],
        }
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: [u8; 4], coverage: f32) {
        if x < 0 || y < 0 {
            return;
        }
        let Ok(x) = usize::try_from(x) else {
            return;
        };
        let Ok(y) = usize::try_from(y) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let coverage = coverage.clamp(0.0, 1.0);
        let src_alpha = f32::from(color[3]) / 255.0 * coverage;
        if src_alpha <= 0.0 {
            return;
        }
        let offset = (y * self.width + x) * 4;
        let inverse = 1.0 - src_alpha;
        let dst_alpha = f32::from(self.pixels[offset + 3]) / 255.0;
        let blend = |channel_index: usize, source_channel: u8| -> u8 {
            let source_premul = f32::from(source_channel) / 255.0 * src_alpha;
            let destination_premul = f32::from(self.pixels[offset + channel_index]) / 255.0 * inverse;
            to_u8(source_premul + destination_premul)
        };
        let out_b = blend(0, color[0]);
        let out_g = blend(1, color[1]);
        let out_r = blend(2, color[2]);
        let out_a = to_u8(src_alpha + dst_alpha * inverse);
        self.pixels[offset] = out_b;
        self.pixels[offset + 1] = out_g;
        self.pixels[offset + 2] = out_r;
        self.pixels[offset + 3] = out_a;
    }

    fn fill_rounded_rect(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        color: [u8; 4],
    ) {
        let Some(width) = i32::try_from(self.width).ok() else {
            return;
        };
        let Some(height) = i32::try_from(self.height).ok() else {
            return;
        };
        let start_x = (x0.floor() as i32).max(0);
        let end_x = (x1.ceil() as i32).min(width);
        let start_y = (y0.floor() as i32).max(0);
        let end_y = (y1.ceil() as i32).min(height);
        for y in start_y..end_y {
            for x in start_x..end_x {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let coverage = rounded_rect_coverage(px, py, x0, y0, x1, y1, radius);
                if coverage > 0.0 {
                    self.blend_pixel(x, y, color, coverage);
                }
            }
        }
    }

    fn draw_text(&mut self, text: &str, origin_x: i32, origin_y: i32, color: [u8; 4]) {
        let advance = (GLYPH_WIDTH + GLYPH_GAP) * GLYPH_SCALE;
        let mut cursor_x = origin_x;
        for ch in text.chars() {
            if let Some(rows) = glyph_rows(ch) {
                for (row_index, bits) in rows.iter().enumerate() {
                    for col in 0..GLYPH_WIDTH {
                        if (bits >> (GLYPH_WIDTH - 1 - col)) & 1 != 0 {
                            for sy in 0..GLYPH_SCALE {
                                for sx in 0..GLYPH_SCALE {
                                    self.blend_pixel(
                                        cursor_x + col * GLYPH_SCALE + sx,
                                        origin_y + row_index as i32 * GLYPH_SCALE + sy,
                                        color,
                                        1.0,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            cursor_x += advance;
        }
    }
}

fn to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn rounded_rect_coverage(
    px: f32,
    py: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
) -> f32 {
    let half_width = (x1 - x0) * 0.5;
    let half_height = (y1 - y0) * 0.5;
    if half_width <= 0.0 || half_height <= 0.0 {
        return 0.0;
    }
    let center_x = (x0 + x1) * 0.5;
    let center_y = (y0 + y1) * 0.5;
    let radius = radius.clamp(0.0, half_width.min(half_height));
    let dx = (px - center_x).abs() - (half_width - radius);
    let dy = (py - center_y).abs() - (half_height - radius);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    let inside = dx.max(dy).min(0.0);
    let distance = outside + inside - radius;
    (0.5 - distance).clamp(0.0, 1.0)
}

fn glyph_rows(ch: char) -> Option<[u8; 7]> {
    match ch {
        '0' => Some([
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ]),
        '1' => Some([
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ]),
        '2' => Some([
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ]),
        '3' => Some([
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ]),
        '4' => Some([
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ]),
        '5' => Some([
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ]),
        '6' => Some([
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ]),
        '7' => Some([
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ]),
        '8' => Some([
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ]),
        '9' => Some([
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ]),
        '+' => Some([
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ]),
        _ => None,
    }
}

fn measure_badge_text(text: &str) -> i32 {
    let chars = text.chars().count();
    if chars == 0 {
        return 0;
    }
    let chars = i32::try_from(chars).unwrap_or(i32::MAX);
    chars * GLYPH_WIDTH * GLYPH_SCALE + (chars - 1) * GLYPH_GAP * GLYPH_SCALE
}

pub(crate) fn render_drag_badge_bgra(count: usize, dark_mode: bool) -> (i32, i32, Vec<u8>) {
    let mut canvas = BadgeCanvas::new(BADGE_WIDTH, BADGE_HEIGHT);
    let palette = badge_palette(dark_mode);

    canvas.fill_rounded_rect(12.0, 10.0, 49.0, 47.0, 7.0, palette.shadow);

    canvas.fill_rounded_rect(17.0, 11.0, 47.0, 45.0, 4.0, palette.page_back_border);
    canvas.fill_rounded_rect(18.0, 12.0, 46.0, 44.0, 3.2, palette.page_back);

    canvas.fill_rounded_rect(13.0, 8.0, 43.0, 42.0, 4.0, palette.page_mid_border);
    canvas.fill_rounded_rect(14.0, 9.0, 42.0, 41.0, 3.2, palette.page_mid);

    canvas.fill_rounded_rect(9.0, 5.0, 39.0, 39.0, 4.0, palette.page_border);
    canvas.fill_rounded_rect(10.0, 6.0, 38.0, 38.0, 3.2, palette.page_front);

    canvas.fill_rounded_rect(14.0, 15.0, 34.0, 17.2, 1.1, palette.accent_line);
    canvas.fill_rounded_rect(14.0, 21.0, 31.0, 22.8, 0.9, palette.page_line);
    canvas.fill_rounded_rect(14.0, 26.0, 34.0, 27.8, 0.9, palette.page_line);
    canvas.fill_rounded_rect(14.0, 31.0, 28.0, 32.8, 0.9, palette.page_line);

    let label = if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    };
    let text_width = measure_badge_text(&label);
    let pill_width = text_width + 12;
    let pill_x1 = 69.0_f32;
    let pill_x0 = pill_x1 - pill_width as f32;
    let pill_y0 = 30.0_f32;
    let pill_y1 = pill_y0 + PILL_HEIGHT as f32;

    canvas.fill_rounded_rect(
        pill_x0 + 1.0,
        pill_y0 + 2.0,
        pill_x1 + 1.0,
        pill_y1 + 2.0,
        9.0,
        palette.pill_shadow,
    );
    canvas.fill_rounded_rect(
        pill_x0 - 2.8,
        pill_y0 - 2.8,
        pill_x1 + 2.8,
        pill_y1 + 2.8,
        11.8,
        palette.pill_outline,
    );
    canvas.fill_rounded_rect(
        pill_x0 - 1.8,
        pill_y0 - 1.8,
        pill_x1 + 1.8,
        pill_y1 + 1.8,
        10.8,
        palette.pill_border,
    );
    canvas.fill_rounded_rect(pill_x0, pill_y0, pill_x1, pill_y1, 9.0, palette.accent);

    let text_x = pill_x0 as i32 + (pill_width - text_width) / 2;
    let text_y =
        pill_y0 as i32 + (PILL_HEIGHT - GLYPH_HEIGHT * GLYPH_SCALE) / 2;
    canvas.draw_text(&label, text_x, text_y, palette.text);

    (canvas.width as i32, canvas.height as i32, canvas.pixels)
}

pub(crate) fn create_drag_badge_hbitmap(
    count: usize,
    dark_mode: bool,
) -> Result<(OwnedHbitmap, i32, i32), String> {
    let (width, height, pixels) = render_drag_badge_bgra(count, dark_mode);
    let width_u32 =
        u32::try_from(width).map_err(|_| "Ancho de insignia inválido.".to_owned())?;
    let height_u32 =
        u32::try_from(height).map_err(|_| "Alto de insignia inválido.".to_owned())?;
    let expected_len = usize::try_from(width_u32)
        .ok()
        .and_then(|w| {
            usize::try_from(height_u32)
                .ok()
                .and_then(|h| w.checked_mul(h))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "Dimensiones de insignia desbordadas.".to_owned())?;
    if pixels.len() != expected_len {
        return Err("El búfer BGRA de la insignia tiene un tamaño incoherente.".to_owned());
    }
    let size_image = u32::try_from(expected_len)
        .map_err(|_| "Tamaño de imagen de insignia inválido.".to_owned())?;
    let header_size = u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>())
        .map_err(|_| "Cabecera DIB inválida.".to_owned())?;

    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: header_size,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: size_image,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        ..Default::default()
    };

    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: `info` es un BITMAPINFO válido para un DIB superior de 32 bits y `bits` es un
    // puntero de salida válido; `None` en HDC crea un DIB independiente del dispositivo.
    let bitmap = unsafe {
        CreateDIBSection(
            None,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )
    }
    .map_err(|err| format!("No se pudo crear el HBITMAP de la insignia: {err}"))?;

    if bits.is_null() {
        // SAFETY: `bitmap` es un HBITMAP válido recién creado y no se transferirá.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        return Err("CreateDIBSection devolvió un búfer de píxeles nulo.".to_owned());
    }

    // SAFETY: CreateDIBSection garantiza que `bits` apunta a `expected_len` bytes escribibles
    // para un DIB de 32 bpp y `pixels` contiene exactamente esa cantidad de bytes legibles.
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
    }

    Ok((OwnedHbitmap(Some(bitmap)), width, height))
}

pub(crate) fn system_drag_threshold_logical(pixels_per_point: f32) -> egui::Vec2 {
    // SAFETY: GetSystemMetrics solo consulta una métrica global del sistema por índice constante.
    let width = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(MIN_DRAG_THRESHOLD_PX);
    // SAFETY: GetSystemMetrics solo consulta una métrica global del sistema por índice constante.
    let height = unsafe { GetSystemMetrics(SM_CYDRAG) }.max(MIN_DRAG_THRESHOLD_PX);
    let scale = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    egui::vec2(width as f32 / scale, height as f32 / scale)
}

#[implement(IDropSource)]
struct DropSource;

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() || grfkeystate.contains(MK_RBUTTON) {
            DRAGDROP_S_CANCEL
        } else if !grfkeystate.contains(MK_LBUTTON) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

pub(crate) fn start_native_drag(paths: &[PathBuf], dark_mode: bool) -> Result<(), String> {
    let data_object = crate::native_clipboard::build_shell_data_object(paths)?;
    let (mut badge, width, height) = create_drag_badge_hbitmap(paths.len(), dark_mode)?;
    let helper: IDragSourceHelper = {
        // SAFETY: CLSID_DragDropHelper es un GUID estático y OLE está inicializado en el hilo UI.
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }
            .map_err(|err| format!("No se pudo crear IDragSourceHelper: {err}"))?
    };
    let Some(bitmap) = badge.handle() else {
        return Err("El HBITMAP de la insignia no está disponible.".to_owned());
    };
    let drag_image = SHDRAGIMAGE {
        sizeDragImage: SIZE {
            cx: width,
            cy: height,
        },
        ptOffset: POINT {
            x: width / 2,
            y: height / 2,
        },
        hbmpDragImage: bitmap,
        crColorKey: COLORREF(DRAG_BADGE_COLOR_KEY),
    };
    // SAFETY: `data_object` y `drag_image` viven durante la llamada y `helper` es un objeto COM
    // válido; `badge` mantiene vivo el HBITMAP hasta que la inicialización tenga éxito.
    unsafe { helper.InitializeFromBitmap(&drag_image, &data_object) }
        .map_err(|err| format!("No se pudo inicializar la imagen de arrastre: {err}"))?;
    let _ = badge.disarm();

    let drop_source: IDropSource = DropSource.into();
    let mut effect = DROPEFFECT_NONE;
    // SAFETY: `data_object` y `drop_source` son interfaces COM válidas que viven durante toda
    // la llamada y `effect` es un puntero de salida válido en pila.
    let result = unsafe {
        DoDragDrop(
            &data_object,
            &drop_source,
            DROPEFFECT_COPY | DROPEFFECT_MOVE,
            &mut effect,
        )
    };
    if result == DRAGDROP_S_CANCEL || result == DRAGDROP_S_DROP || result.is_ok() {
        Ok(())
    } else {
        let error = windows::core::Error::from(result);
        Err(format!("DoDragDrop falló: {error}"))
    }
}

pub(crate) struct NativeDropTargetGuard {
    hwnd: HWND,
}

impl Drop for NativeDropTargetGuard {
    fn drop(&mut self) {
        // SAFETY: `self.hwnd` es la ventana donde se registró nuestro IDropTarget; revocarlo
        // desvincula el objeto COM de la ventana.
        let _ = unsafe { RevokeDragDrop(self.hwnd) };
    }
}

struct ComInitGuard {
    initialized: bool,
}

impl ComInitGuard {
    fn new() -> Result<Self, String> {
        // SAFETY: Inicializa COM en un apartamento STA en el hilo worker dedicado actual.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result.is_ok() {
            Ok(Self { initialized: true })
        } else {
            let error = windows::core::Error::from(result);
            Err(format!(
                "No se pudo inicializar COM en el hilo de extracción: {error}"
            ))
        }
    }
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Empareja la llamada correcta a CoInitializeEx en el mismo hilo.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct OwnedStgMedium {
    medium: STGMEDIUM,
    armed: bool,
}

impl OwnedStgMedium {
    fn new(medium: STGMEDIUM) -> Self {
        Self {
            medium,
            armed: true,
        }
    }

    fn as_ref(&self) -> &STGMEDIUM {
        &self.medium
    }
}

impl Drop for OwnedStgMedium {
    fn drop(&mut self) {
        if self.armed {
            // SAFETY: `medium` fue devuelto por COM y todavía no se ha transferido.
            unsafe {
                ReleaseStgMedium(&raw mut self.medium);
            }
        }
    }
}

#[derive(Clone, Debug)]
enum DropSourceInfo {
    Files(Vec<PathBuf>),
    Virtual,
}

impl DropSourceInfo {
    fn parts(&self) -> (&[PathBuf], bool) {
        match self {
            Self::Files(paths) => (paths.as_slice(), false),
            Self::Virtual => (&[], true),
        }
    }
}

fn read_hdrop_paths(data_object: &IDataObject) -> Option<Vec<PathBuf>> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: `data_object` es COM válido y `format` vive durante la llamada.
    let medium = unsafe { data_object.GetData(&format) }.ok()?;
    let medium = OwnedStgMedium::new(medium);
    let stg = medium.as_ref();
    if stg.tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    // SAFETY: El contrato COM garantiza que la unión contiene `hGlobal` para TYMED_HGLOBAL.
    let hglobal = unsafe { stg.u.hGlobal };
    if hglobal.0.is_null() {
        return None;
    }
    let hdrop = HDROP(hglobal.0);
    // SAFETY: `hdrop` es un HDROP válido mientras viva el STGMEDIUM; 0xFFFFFFFF consulta el conteo.
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    if count == 0 || count > MAX_HDROP_FILES {
        return None;
    }
    let mut paths = Vec::new();
    for index in 0..count {
        // SAFETY: `hdrop` sigue vivo y `index` está dentro del rango informado por el conteo.
        let length = unsafe { DragQueryFileW(hdrop, index, None) };
        let Ok(length) = usize::try_from(length) else {
            continue;
        };
        if length == 0 {
            continue;
        }
        let mut buffer = vec![0u16; length.saturating_add(1)];
        // SAFETY: `buffer` tiene capacidad para `length + 1` unidades UTF-16 y `hdrop` es válido.
        let copied = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) };
        let Ok(copied) = usize::try_from(copied) else {
            continue;
        };
        let end = copied.min(buffer.len());
        if end == 0 {
            continue;
        }
        let value = String::from_utf16_lossy(&buffer[..end]);
        if !value.is_empty() {
            paths.push(PathBuf::from(value));
        }
    }
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

fn has_file_group_descriptor(data_object: &IDataObject) -> bool {
    let format_id = crate::native_clipboard::file_group_descriptor_format();
    if format_id == 0 {
        return false;
    }
    for tymed in [TYMED_HGLOBAL.0 as u32, TYMED_ISTREAM.0 as u32] {
        let format = FORMATETC {
            cfFormat: format_id,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed,
        };
        // SAFETY: `data_object` es COM válido y `format` vive durante la consulta.
        let result = unsafe { data_object.QueryGetData(&format) };
        if result.is_ok() {
            return true;
        }
    }
    false
}

fn inspect_data_object(data_object: &IDataObject) -> Option<DropSourceInfo> {
    if let Some(paths) = read_hdrop_paths(data_object) {
        return Some(DropSourceInfo::Files(paths));
    }
    if has_file_group_descriptor(data_object) {
        return Some(DropSourceInfo::Virtual);
    }
    None
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn effect_to_dropeffect(effect: ResolvedDropEffect) -> DROPEFFECT {
    match effect {
        ResolvedDropEffect::None => DROPEFFECT_NONE,
        ResolvedDropEffect::Copy => DROPEFFECT_COPY,
        ResolvedDropEffect::Move => DROPEFFECT_MOVE,
    }
}

fn write_drop_effect(target: *mut DROPEFFECT, effect: DROPEFFECT) {
    if !target.is_null() {
        // SAFETY: `target` es un puntero de salida no nulo válido según el contrato de IDropTarget.
        unsafe {
            *target = effect;
        }
    }
}

fn screen_point(pt: &POINTL) -> POINT {
    POINT { x: pt.x, y: pt.y }
}

struct NativeDropTarget {
    hwnd: HWND,
    ctx: egui::Context,
    state: Arc<Mutex<DropTargetState>>,
    helper: Option<IDropTargetHelper>,
    session: Mutex<Option<DropSourceInfo>>,
}

impl NativeDropTarget {
    fn logical_point(&self, pt: &POINTL) -> egui::Pos2 {
        let ppp = lock_unpoisoned(&self.state).pixels_per_point;
        let scale = if ppp.is_finite() && ppp > 0.0 {
            ppp
        } else {
            1.0
        };
        let mut point = POINT { x: pt.x, y: pt.y };
        // SAFETY: `self.hwnd` es la ventana destino registrada y `point` es un POINT mutable
        // en pila; ScreenToClient convierte coordenadas de pantalla a cliente.
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut point);
        }
        egui::pos2(point.x as f32 / scale, point.y as f32 / scale)
    }

    fn helper_drag_enter(
        &self,
        data_object: &IDataObject,
        pt: &POINTL,
        effect: DROPEFFECT,
    ) {
        if let Some(helper) = &self.helper {
            let point = screen_point(pt);
            // SAFETY: `helper` es COM válido, `self.hwnd` es la ventana destino y `point` vive en pila.
            let _ = unsafe { helper.DragEnter(self.hwnd, data_object, &point, effect) };
        }
    }

    fn helper_drag_over(&self, pt: &POINTL, effect: DROPEFFECT) {
        if let Some(helper) = &self.helper {
            let point = screen_point(pt);
            // SAFETY: `helper` es COM válido y `point` vive en pila durante la llamada.
            let _ = unsafe { helper.DragOver(&point, effect) };
        }
    }

    fn helper_drag_leave(&self) {
        if let Some(helper) = &self.helper {
            // SAFETY: `helper` es un objeto COM válido; DragLeave no usa punteros externos.
            let _ = unsafe { helper.DragLeave() };
        }
    }

    fn helper_drop(&self, data_object: &IDataObject, pt: &POINTL, effect: DROPEFFECT) {
        if let Some(helper) = &self.helper {
            let point = screen_point(pt);
            // SAFETY: `helper` y `data_object` son COM válidos y `point` vive en pila.
            let _ = unsafe { helper.Drop(data_object, &point, effect) };
        }
    }

    fn on_drag_enter(
        &self,
        data_object: &IDataObject,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
    ) -> DROPEFFECT {
        let Some(info) = inspect_data_object(data_object) else {
            *lock_unpoisoned(&self.session) = None;
            let changed = lock_unpoisoned(&self.state).clear_hover();
            if changed {
                self.ctx.request_repaint();
            }
            self.helper_drag_enter(data_object, pt, DROPEFFECT_NONE);
            return DROPEFFECT_NONE;
        };

        *lock_unpoisoned(&self.session) = Some(info);
        let position = self.logical_point(pt);
        let now = Instant::now();
        let ctrl = keys.contains(MK_CONTROL);
        let shift = keys.contains(MK_SHIFT);
        let (snapshot, remaining, changed) = {
            let session = lock_unpoisoned(&self.session);
            let Some(info) = session.as_ref() else {
                return DROPEFFECT_NONE;
            };
            let (sources, is_virtual) = info.parts();
            let mut state = lock_unpoisoned(&self.state);
            state.update_hover(position, sources, is_virtual, ctrl, shift, now)
        };

        if changed {
            self.ctx.request_repaint();
        }
        if let Some(remaining) = remaining {
            self.ctx.request_repaint_after(remaining);
        }
        let effect = effect_to_dropeffect(snapshot.effect);
        self.helper_drag_enter(data_object, pt, effect);
        effect
    }

    fn on_drag_over(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL) -> DROPEFFECT {
        let position = self.logical_point(pt);
        let now = Instant::now();
        let ctrl = keys.contains(MK_CONTROL);
        let shift = keys.contains(MK_SHIFT);
        let result = {
            let session = lock_unpoisoned(&self.session);
            let Some(info) = session.as_ref() else {
                return DROPEFFECT_NONE;
            };
            let (sources, is_virtual) = info.parts();
            let mut state = lock_unpoisoned(&self.state);
            state.update_hover(position, sources, is_virtual, ctrl, shift, now)
        };
        let (snapshot, remaining, changed) = result;
        if changed {
            self.ctx.request_repaint();
        }
        if let Some(remaining) = remaining {
            self.ctx.request_repaint_after(remaining);
        }
        let effect = effect_to_dropeffect(snapshot.effect);
        self.helper_drag_over(pt, effect);
        effect
    }

    fn on_drag_leave(&self) {
        *lock_unpoisoned(&self.session) = None;
        let changed = lock_unpoisoned(&self.state).clear_hover();
        if changed {
            self.ctx.request_repaint();
        }
        self.helper_drag_leave();
    }

    fn on_drop(
        &self,
        data_object: &IDataObject,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
    ) -> DROPEFFECT {
        let info = inspect_data_object(data_object).or_else(|| {
            lock_unpoisoned(&self.session)
                .as_ref()
                .map(|info| info.clone())
        });
        let Some(info) = info else {
            self.on_drag_leave();
            return DROPEFFECT_NONE;
        };

        let position = self.logical_point(pt);
        let ctrl = keys.contains(MK_CONTROL);
        let shift = keys.contains(MK_SHIFT);
        let (sources, is_virtual) = info.parts();
        let (kind, target_dir, effect, had_hover) = {
            let mut state = lock_unpoisoned(&self.state);
            let zone = state.hit_test(position);
            let effect = match &zone {
                Some(zone) => {
                    state.effect_for_kind(&zone.kind, sources, is_virtual, ctrl, shift)
                }
                None => ResolvedDropEffect::None,
            };
            let kind = zone.map(|zone| zone.kind);
            let target_dir = kind
                .as_ref()
                .and_then(|kind| state.target_dir_for_kind(kind));
            let had_hover = state.clear_hover();
            (kind, target_dir, effect, had_hover)
        };
        *lock_unpoisoned(&self.session) = None;

        let mut final_effect = effect;
        let mut pending = None;
        if final_effect != ResolvedDropEffect::None
            && let Some(kind) = kind
        {
            match kind {
                DropTargetKind::SidebarTrash => {
                    if !is_virtual && !sources.is_empty() {
                        pending = Some(PendingDrop::Trash {
                            paths: sources.to_vec(),
                        });
                    } else {
                        final_effect = ResolvedDropEffect::None;
                    }
                }
                _ => {
                    let Some(target_dir) = target_dir else {
                        final_effect = ResolvedDropEffect::None;
                        self.ctx.request_repaint();
                        let effect = effect_to_dropeffect(final_effect);
                        self.helper_drop(data_object, pt, effect);
                        return effect;
                    };
                    if is_virtual {
                        match MarshaledDataObject::marshal(data_object) {
                            Ok(marshaled) => {
                                pending = Some(PendingDrop::Virtual {
                                    marshaled,
                                    target_dir,
                                });
                            }
                            Err(_) => final_effect = ResolvedDropEffect::None,
                        }
                    } else if !sources.is_empty() {
                        pending = Some(PendingDrop::Files {
                            paths: sources.to_vec(),
                            target_dir,
                            copy: final_effect == ResolvedDropEffect::Copy,
                        });
                    } else {
                        final_effect = ResolvedDropEffect::None;
                    }
                }
            }
        }

        let pushed = if let Some(drop) = pending {
            lock_unpoisoned(&self.state).pending_drops.push(drop);
            true
        } else {
            false
        };
        if had_hover || pushed {
            self.ctx.request_repaint();
        }
        let effect = effect_to_dropeffect(final_effect);
        self.helper_drop(data_object, pt, effect);
        effect
    }
}

#[implement(IDropTarget)]
struct NativeDropTargetCom(NativeDropTarget);

impl IDropTarget_Impl for NativeDropTargetCom_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<IDataObject>,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let effect = match pdataobj.as_ref() {
            Some(data_object) => self.0.on_drag_enter(data_object, grfkeystate, pt),
            None => DROPEFFECT_NONE,
        };
        write_drop_effect(pdweffect, effect);
        Ok(())
    }

    fn DragOver(
        &self,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let effect = self.0.on_drag_over(grfkeystate, pt);
        write_drop_effect(pdweffect, effect);
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        self.0.on_drag_leave();
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<IDataObject>,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let effect = match pdataobj.as_ref() {
            Some(data_object) => self.0.on_drop(data_object, grfkeystate, pt),
            None => {
                self.0.on_drag_leave();
                DROPEFFECT_NONE
            }
        };
        write_drop_effect(pdweffect, effect);
        Ok(())
    }
}

pub(crate) fn install_drop_target(
    hwnd_raw: isize,
    ctx: egui::Context,
    state: Arc<Mutex<DropTargetState>>,
) -> Option<NativeDropTargetGuard> {
    if hwnd_raw == 0 {
        return None;
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);
    // SAFETY: `hwnd` es la ventana Win32 del viewport; retirar el IDropTarget de winit es
    // intencional y se ignora el error si no había ninguno registrado.
    let _ = unsafe { RevokeDragDrop(hwnd) };

    let helper = {
        // SAFETY: CLSID_DragDropHelper es un GUID estático y CoCreateInstance crea el helper
        // COM en el hilo UI con OLE ya inicializado por el framework de ventana.
        let result: windows::core::Result<IDropTargetHelper> = unsafe {
            CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)
        };
        result.ok()
    };

    let target: IDropTarget = NativeDropTargetCom(NativeDropTarget {
        hwnd,
        ctx,
        state,
        helper,
        session: Mutex::new(None),
    })
    .into();
    // SAFETY: `hwnd` es una ventana válida y `target` es un IDropTarget COM vivo;
    // RegisterDragDrop añade su propia referencia al objeto.
    let registered = unsafe { RegisterDragDrop(hwnd, &target) };
    if registered.is_err() {
        return None;
    }
    Some(NativeDropTargetGuard { hwnd })
}

fn extract_virtual_drop_worker(
    marshaled: &mut MarshaledDataObject,
    target_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    let _com = ComInitGuard::new()?;
    let Some(stream) = marshaled.stream.take() else {
        return Err("El flujo COM del arrastre virtual ya fue consumido.".to_owned());
    };
    let stream = ManuallyDrop::new(stream);
    // SAFETY: `stream` es un IStream serializado por CoMarshalInterThreadInterfaceInStream;
    // CoGetInterfaceAndReleaseStream toma su propiedad y libera el flujo al terminar.
    let data_object: IDataObject =
        unsafe { CoGetInterfaceAndReleaseStream::<_, IDataObject>(&*stream) }.map_err(|err| {
            format!("No se pudo deserializar el objeto arrastrado en el hilo worker: {err}")
        })?;
    crate::native_clipboard::extract_virtual_files_from_data_object(&data_object, target_dir)
}

pub(crate) fn spawn_extract_virtual_drop(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    mut marshaled: MarshaledDataObject,
    target_dir: PathBuf,
) {
    let error_ctx = ctx.clone();
    let error_tx = tx.clone();
    let error_target = target_dir.clone();
    let spawn_result = std::thread::Builder::new()
        .name("yex-virtual-drop".to_owned())
        .spawn(move || {
            let result = extract_virtual_drop_worker(&mut marshaled, &target_dir);
            let _ = tx.send(FsMessage::VirtualFilesPasted { target_dir, result });
            ctx.request_repaint();
        });
    if let Err(error) = spawn_result {
        let _ = error_tx.send(FsMessage::VirtualFilesPasted {
            target_dir: error_target,
            result: Err(format!(
                "No se pudo iniciar el hilo de extracción de archivos virtuales: {error}"
            )),
        });
        error_ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn path(value: &str) -> PathBuf {
        PathBuf::from(value)
    }

    #[test]
    fn resolve_drop_effect_moves_within_same_volume_and_copies_across_volumes() {
        let source = vec![path(r"C:\origen\archivo.txt")];
        assert_eq!(
            resolve_drop_effect(
                &source,
                false,
                Path::new(r"C:\destino"),
                false,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::Move
        );
        assert_eq!(
            resolve_drop_effect(
                &source,
                false,
                Path::new(r"D:\destino"),
                false,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::Copy
        );
        assert_eq!(
            resolve_drop_effect(
                &source,
                false,
                Path::new(r"D:\destino"),
                false,
                false,
                false,
                true,
            ),
            ResolvedDropEffect::None
        );
    }

    #[test]
    fn resolve_drop_effect_respects_ctrl_and_shift() {
        let source = vec![path(r"C:\origen\archivo.txt")];
        assert_eq!(
            resolve_drop_effect(
                &source,
                false,
                Path::new(r"C:\destino"),
                true,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::Copy
        );
        assert_eq!(
            resolve_drop_effect(
                &source,
                false,
                Path::new(r"D:\destino"),
                false,
                true,
                true,
                true,
            ),
            ResolvedDropEffect::Move
        );
        assert_eq!(
            resolve_drop_effect(
                &source,
                false,
                Path::new(r"D:\destino"),
                false,
                true,
                true,
                false,
            ),
            ResolvedDropEffect::Copy
        );
    }

    #[test]
    fn resolve_drop_effect_virtual_copies_only_when_copy_is_allowed() {
        let sources: [PathBuf; 0] = [];
        assert_eq!(
            resolve_drop_effect(
                &sources,
                true,
                Path::new(r"C:\destino"),
                false,
                true,
                true,
                false,
            ),
            ResolvedDropEffect::Copy
        );
        assert_eq!(
            resolve_drop_effect(
                &sources,
                true,
                Path::new(r"C:\destino"),
                true,
                false,
                false,
                true,
            ),
            ResolvedDropEffect::None
        );
    }

    #[test]
    fn resolve_drop_effect_rejects_folder_onto_itself_or_descendant() {
        let folder = vec![path(r"C:\origen\carpeta")];
        assert_eq!(
            resolve_drop_effect(
                &folder,
                false,
                Path::new(r"C:\origen\carpeta"),
                true,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::None
        );
        assert_eq!(
            resolve_drop_effect(
                &folder,
                false,
                Path::new(r"C:\origen\carpeta\sub"),
                true,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::None
        );
        let nested = vec![path(r"C:\origen\carpeta\archivo.txt")];
        assert_eq!(
            resolve_drop_effect(
                &nested,
                false,
                Path::new(r"C:\origen\carpeta"),
                false,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::None
        );
    }

    #[test]
    fn resolve_drop_effect_same_folder_is_silent_without_ctrl_and_copies_with_ctrl() {
        let sources = vec![path(r"C:\carpeta\a.txt"), path(r"C:\carpeta\b.txt")];
        assert_eq!(
            resolve_drop_effect(
                &sources,
                false,
                Path::new(r"C:\carpeta"),
                false,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::None
        );
        assert_eq!(
            resolve_drop_effect(
                &sources,
                false,
                Path::new(r"C:\carpeta"),
                true,
                false,
                true,
                true,
            ),
            ResolvedDropEffect::Copy
        );
    }

    #[test]
    fn render_drag_badge_produces_expected_dimensions_and_premultiplied_pixels() {
        for dark_mode in [false, true] {
            for count in [1usize, 5, 120] {
                let (width, height, pixels) = render_drag_badge_bgra(count, dark_mode);
                assert_eq!((width, height), (BADGE_WIDTH, BADGE_HEIGHT));
                assert_eq!(
                    pixels.len(),
                    usize::try_from(width * height * 4).expect("tamaño válido")
                );
                assert!(
                    pixels.chunks_exact(4).any(|pixel| pixel[3] > 0),
                    "la insignia debe contener píxeles visibles"
                );
                for pixel in pixels.chunks_exact(4) {
                    assert!(
                        pixel[0] <= pixel[3] && pixel[1] <= pixel[3] && pixel[2] <= pixel[3],
                        "el bitmap BGRA debe estar premultiplicado"
                    );
                }
            }
        }
        let light = render_drag_badge_bgra(5, false).2;
        let dark = render_drag_badge_bgra(5, true).2;
        assert_ne!(light, dark);
        let one = render_drag_badge_bgra(1, false).2;
        let many = render_drag_badge_bgra(120, false).2;
        assert_ne!(one, many);
    }

    #[test]
    fn render_drag_badge_uses_high_contrast_blue_bgra_and_never_color_key() {
        const ACCENT_BGRA: [u8; 4] = [0xEB, 0x63, 0x25, 0xFF];
        const WHITE_BGRA: [u8; 4] = [255, 255, 255, 255];

        fn badge_pill_bounds(count: usize) -> (i32, i32, i32, i32) {
            let label = if count > 99 {
                "99+".to_owned()
            } else {
                count.to_string()
            };
            let text_width = measure_badge_text(&label);
            let pill_width = text_width + 12;
            let pill_x1 = 69;
            let pill_x0 = pill_x1 - pill_width;
            let pill_y0 = 30;
            (pill_x0, pill_y0, pill_x1, pill_y0 + PILL_HEIGHT)
        }

        fn wcag_relative_luminance_bgra(px: [u8; 4]) -> f32 {
            let linear = |channel: u8| {
                let value = f32::from(channel) / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(px[2]) + 0.7152 * linear(px[1]) + 0.0722 * linear(px[0])
        }

        fn contrast_ratio(luminance_a: f32, luminance_b: f32) -> f32 {
            let (lighter, darker) = if luminance_a >= luminance_b {
                (luminance_a, luminance_b)
            } else {
                (luminance_b, luminance_a)
            };
            (lighter + 0.05) / (darker + 0.05)
        }

        for dark_mode in [false, true] {
            for count in [1usize, 12] {
                let (width, height, pixels) = render_drag_badge_bgra(count, dark_mode);
                assert_eq!((width, height), (BADGE_WIDTH, BADGE_HEIGHT));
                let width_usize = usize::try_from(width).unwrap_or(0);
                let pixel_at = |x: i32, y: i32| -> [u8; 4] {
                    let x = usize::try_from(x).unwrap_or(0);
                    let y = usize::try_from(y).unwrap_or(0);
                    let index = (y * width_usize + x) * 4;
                    [
                        pixels[index],
                        pixels[index + 1],
                        pixels[index + 2],
                        pixels[index + 3],
                    ]
                };
                let (pill_x0, pill_y0, pill_x1, pill_y1) = badge_pill_bounds(count);
                let mut accent_pixels = 0usize;
                let mut blue_dominant_pixels = 0usize;
                let mut white_digit_pixels = 0usize;
                let mut accent_sample = None;
                for y in pill_y0..pill_y1 {
                    for x in pill_x0..pill_x1 {
                        let px = pixel_at(x, y);
                        if px == ACCENT_BGRA {
                            accent_pixels += 1;
                            if accent_sample.is_none() {
                                accent_sample = Some(px);
                            }
                        }
                        if px[3] == 255 && px[0] > px[2] {
                            blue_dominant_pixels += 1;
                        }
                        let in_digit_interior = x >= pill_x0 + 3
                            && x < pill_x1 - 3
                            && y >= pill_y0 + 3
                            && y < pill_y1 - 3;
                        if in_digit_interior && px == WHITE_BGRA {
                            white_digit_pixels += 1;
                        }
                    }
                }
                assert!(
                    accent_pixels > 0,
                    "la píldora debe rellenarse en azul #2563EB BGRA (dark_mode={dark_mode}, count={count})"
                );
                assert!(
                    blue_dominant_pixels > 0,
                    "el canal azul debe predominar sobre el rojo en la píldora"
                );
                assert!(
                    white_digit_pixels > 0,
                    "el dígito debe tener píxeles blancos puros dentro de la píldora (dark_mode={dark_mode}, count={count})"
                );
                let Some(accent) = accent_sample else {
                    panic!("falta la muestra de azul acento");
                };
                assert!(accent[0] > accent[2]);
                let ratio = contrast_ratio(
                    wcag_relative_luminance_bgra(accent),
                    wcag_relative_luminance_bgra(WHITE_BGRA),
                );
                assert!(
                    ratio > 4.5,
                    "contraste insuficiente entre #2563EB y blanco puro: {ratio}"
                );
                for pixel in pixels.chunks_exact(4) {
                    let packed =
                        u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
                    assert_ne!(
                        packed & 0x00FF_FFFF,
                        DRAG_BADGE_COLOR_KEY,
                        "ningún píxel de la insignia debe coincidir con la clave de color"
                    );
                }
            }
        }
    }

    #[test]
    fn create_drag_badge_hbitmap_creates_bitmaps_and_raii_cleans_up() {
        for count in [1usize, 5, 120] {
            let (mut badge, width, height) =
                create_drag_badge_hbitmap(count, false).expect("HBITMAP válido");
            assert_eq!((width, height), (BADGE_WIDTH, BADGE_HEIGHT));
            let bitmap = badge.disarm();
            assert!(!bitmap.is_invalid());
            assert!(badge.disarm().is_invalid());
            let owned = OwnedHbitmap(Some(bitmap));
            drop(owned);
            drop(badge);
        }
        let (badge, width, height) =
            create_drag_badge_hbitmap(5, true).expect("HBITMAP oscuro válido");
        assert_eq!((width, height), (BADGE_WIDTH, BADGE_HEIGHT));
        drop(badge);
    }

    #[test]
    fn spring_loaded_tab_tracker_waits_full_delay_and_fires_once() {
        let mut tracker = SpringLoadedTabTracker::default();
        let start = Instant::now();
        assert_eq!(tracker.update(Some(2), start), None);
        assert_eq!(
            tracker.remaining(start),
            Some(SpringLoadedTabTracker::SPRING_LOAD_DELAY)
        );
        let before = start + Duration::from_millis(499);
        assert_eq!(tracker.update(Some(2), before), None);
        assert_eq!(tracker.remaining(before), Some(Duration::from_millis(1)));
        let due = start + Duration::from_millis(500);
        assert_eq!(tracker.update(Some(2), due), Some(2));
        assert_eq!(tracker.remaining(due), None);
        assert_eq!(
            tracker.update(Some(2), start + Duration::from_millis(900)),
            None
        );
    }

    #[test]
    fn spring_loaded_tab_tracker_resets_on_leave_or_tab_change() {
        let mut tracker = SpringLoadedTabTracker::default();
        let start = Instant::now();
        assert_eq!(tracker.update(Some(0), start), None);
        assert_eq!(
            tracker.update(None, start + Duration::from_millis(300)),
            None
        );
        assert_eq!(tracker.remaining(start + Duration::from_millis(300)), None);
        assert_eq!(
            tracker.update(Some(0), start + Duration::from_millis(400)),
            None
        );
        assert_eq!(
            tracker.update(Some(0), start + Duration::from_millis(899)),
            None
        );
        assert_eq!(
            tracker.update(Some(0), start + Duration::from_millis(900)),
            Some(0)
        );

        tracker.reset();
        assert_eq!(tracker.update(Some(1), start), None);
        assert_eq!(
            tracker.update(Some(2), start + Duration::from_millis(300)),
            None
        );
        assert_eq!(
            tracker.update(Some(2), start + Duration::from_millis(799)),
            None
        );
        assert_eq!(
            tracker.update(Some(2), start + Duration::from_millis(800)),
            Some(2)
        );
    }

    #[test]
    fn drop_target_state_prioritizes_specific_zones_and_clears_zones_each_frame() {
        let mut state = DropTargetState::default();
        state.begin_frame(1.0);
        let background = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 200.0));
        let folder = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(40.0, 40.0));
        state.register_zone(
            background,
            DropTargetKind::Background(path(r"C:\actual")),
        );
        state.register_zone(
            folder,
            DropTargetKind::Folder(path(r"C:\actual\sub")),
        );
        let sources = vec![path(r"C:\otro\archivo.txt")];
        let now = Instant::now();
        let (snapshot, _, _) =
            state.update_hover(egui::pos2(20.0, 20.0), &sources, false, false, false, now);
        assert_eq!(
            snapshot.hovered_kind,
            Some(DropTargetKind::Folder(path(r"C:\actual\sub")))
        );
        assert_eq!(snapshot.effect, ResolvedDropEffect::Move);
        assert!(state.is_dragging_over());
        assert!(state.drain_drops().is_empty());

        state.begin_frame(1.0);
        let (snapshot, _, _) =
            state.update_hover(egui::pos2(20.0, 20.0), &sources, false, false, false, now);
        assert_eq!(snapshot.hovered_kind, None);
        assert_eq!(snapshot.effect, ResolvedDropEffect::None);
        assert!(state.clear_hover());
        assert!(!state.is_dragging_over());
    }

    #[test]
    fn system_drag_threshold_uses_physical_metrics_and_fallbacks() {
        let logical_one = system_drag_threshold_logical(1.0);
        assert!(logical_one.x >= 4.0 && logical_one.y >= 4.0);
        let logical_two = system_drag_threshold_logical(2.0);
        assert!(logical_two.x >= 2.0 && logical_two.y >= 2.0);
        assert!(logical_one.x >= logical_two.x);
        assert_eq!(system_drag_threshold_logical(0.0), logical_one);
    }
}
