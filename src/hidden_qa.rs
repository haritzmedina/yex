use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, mpsc};

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, RawInput};
use serde::Deserialize;
use serde_json::json;

use crate::app::YexApp;
use crate::ui::modals::Dialog;

pub const MESSAGE: u32 = 0x8000 + 0x79;
static QA: OnceLock<Qa> = OnceLock::new();
static DEMO: OnceLock<Option<DemoFixture>> = OnceLock::new();

struct Qa {
    root: PathBuf,
    input: Mutex<VecDeque<(usize, isize)>>,
    report: mpsc::Sender<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
struct DemoDrive {
    path: PathBuf,
    #[serde(default)]
    label: String,
    #[serde(default)]
    total_space: u64,
    #[serde(default)]
    available_space: u64,
    #[serde(default)]
    remote: bool,
}

#[derive(Clone, Debug, Deserialize)]
struct DemoPathAlias {
    from: String,
    to: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct DemoFixture {
    #[serde(default)]
    drives: Vec<DemoDrive>,
    #[serde(default)]
    path_alias: Option<DemoPathAlias>,
}

fn demo() -> Option<&'static DemoFixture> {
    DEMO.get_or_init(|| {
        let qa = QA.get()?;
        let path = qa.root.join("demo.json");
        let bytes = std::fs::read(&path).ok()?;
        match serde_json::from_slice::<DemoFixture>(&bytes) {
            Ok(fixture) => Some(fixture),
            Err(error) => {
                eprintln!(
                    "yex QA: demo.json inválido en «{}»: {error}",
                    path.display()
                );
                None
            }
        }
    })
    .as_ref()
}

/// Unidades sintéticas declaradas en `demo.json` del escritorio oculto de QA.
pub fn demo_drives() -> Option<Vec<crate::fs_ops::DriveInfo>> {
    let fixture = demo()?;
    if fixture.drives.is_empty() {
        return None;
    }
    Some(
        fixture
            .drives
            .iter()
            .map(|drive| crate::fs_ops::DriveInfo {
                path: drive.path.clone(),
                label: drive.label.clone(),
                total_space: drive.total_space,
                available_space: drive.available_space,
                remote: drive.remote,
                sleeping: false,
            })
            .collect(),
    )
}

fn replace_path_prefix(path: &Path, from: &str, to: &str) -> Option<PathBuf> {
    let from = from.trim_end_matches(['\\', '/']);
    let to = to.trim_end_matches(['\\', '/']);
    if from.is_empty() {
        return None;
    }
    let original = path.to_string_lossy();
    let trimmed = original.trim_end_matches(['\\', '/']);
    if trimmed.len() < from.len() {
        return None;
    }
    let candidate = trimmed.get(..from.len())?;
    if !candidate.eq_ignore_ascii_case(from) {
        return None;
    }
    let remainder = &trimmed[from.len()..];
    if !remainder.is_empty() && !remainder.starts_with(['\\', '/']) {
        return None;
    }
    let replacement = format!("{to}{remainder}");
    Some(PathBuf::from(replacement))
}

/// Reemplaza el prefijo `path_alias.from` por `path_alias.to` sólo para mostrar rutas.
pub fn remap_display_path(path: &Path) -> PathBuf {
    let Some(alias) = demo().and_then(|fixture| fixture.path_alias.as_ref()) else {
        return path.to_path_buf();
    };
    replace_path_prefix(path, &alias.from, &alias.to).unwrap_or_else(|| path.to_path_buf())
}

/// Invierte `path_alias` al interpretar una ruta ficticia escrita en la barra de direcciones.
pub fn remap_input_path(path: &Path) -> PathBuf {
    let Some(alias) = demo().and_then(|fixture| fixture.path_alias.as_ref()) else {
        return path.to_path_buf();
    };
    replace_path_prefix(path, &alias.to, &alias.from).unwrap_or_else(|| path.to_path_buf())
}

pub fn start(path: &Path) {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetThreadDesktop(thread: u32) -> *mut c_void;
        fn GetUserObjectInformationW(
            handle: *mut c_void,
            index: i32,
            info: *mut c_void,
            len: u32,
            needed: *mut u32,
        ) -> i32;
    }
    const UOI_NAME: i32 = 2;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    let mut name = [0u16; 128];
    let mut bytes = 0;
    // SAFETY: `GetThreadDesktop(GetCurrentThreadId())` devuelve el escritorio del hilo actual;
    // `name` tiene capacidad `size_of_val(&name)` bytes y `bytes` es escribible en pila.
    let ok = unsafe {
        GetUserObjectInformationW(
            GetThreadDesktop(GetCurrentThreadId()),
            UOI_NAME,
            name.as_mut_ptr().cast(),
            u32::try_from(std::mem::size_of_val(&name)).unwrap_or(256),
            &mut bytes,
        )
    };
    let end = name.iter().position(|&ch| ch == 0).unwrap_or(name.len());
    assert!(ok != 0 && String::from_utf16_lossy(&name[..end]) == "yex_qa_hidden");

    let (report, reports) = mpsc::channel::<serde_json::Value>();
    let root = path.to_path_buf();
    let output = root.join("snapshot.json");
    std::thread::spawn(move || {
        for report in reports {
            let temporary = output.with_extension("tmp");
            std::fs::write(&temporary, report.to_string()).expect("write QA snapshot");
            std::fs::rename(temporary, &output).expect("publish QA snapshot");
        }
    });
    assert!(
        QA.set(Qa {
            root,
            input: Mutex::default(),
            report
        })
        .is_ok()
    );
}

pub fn config_path() -> Option<PathBuf> {
    QA.get().map(|qa| qa.root.join("config.toml"))
}

pub fn enqueue(code: usize, value: isize) -> bool {
    let Some(qa) = QA.get() else { return false };
    qa.input.lock().unwrap().push_back((code, value));
    true
}

pub fn feed(ctx: &egui::Context, input: &mut RawInput, snapshot: &mut Option<isize>) {
    let Some(qa) = QA.get() else { return };
    if demo().is_some() {
        ctx.set_pixels_per_point(1.0);
    }
    input.focused = true;
    for (code, value) in qa.input.lock().unwrap().drain(..) {
        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        };
        match code {
            0 => *snapshot = Some(value),
            1 => {
                let key = match value & 0xFF {
                    8 => Key::Backspace,
                    13 => Key::Enter,
                    27 => Key::Escape,
                    32 => Key::Space,
                    33 => Key::PageUp,
                    34 => Key::PageDown,
                    35 => Key::End,
                    36 => Key::Home,
                    37 => Key::ArrowLeft,
                    38 => Key::ArrowUp,
                    39 => Key::ArrowRight,
                    40 => Key::ArrowDown,
                    65 => Key::A,
                    67 => Key::C,
                    75 => Key::K,
                    76 => Key::L,
                    90 => Key::Z,
                    113 => Key::F2,
                    _ => panic!("unknown QA key: {value}"),
                };
                let modifiers = Modifiers {
                    ctrl: value & 0x100 != 0,
                    command: value & 0x100 != 0,
                    shift: value & 0x200 != 0,
                    ..Modifiers::NONE
                };
                input.events.push(Event::ModifiersChanged(modifiers));
                for pressed in [true, false] {
                    input.events.push(Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed,
                        repeat: false,
                        modifiers,
                    });
                }
                if key == Key::C && modifiers.ctrl {
                    // Igual que egui-winit al traducir Ctrl+C: egui entrega Event::Copy a la app.
                    input.events.push(Event::Copy);
                }
            }
            2 => {
                let ch = char::from_u32(value as u32).expect("QA text character");
                if let Some(Event::Text(text)) = input.events.last_mut() {
                    text.push(ch);
                } else {
                    input.events.push(Event::Text(ch.to_string()));
                }
            }
            3..=6 => {
                let pos = Pos2::new((value & 0xFFFF) as f32, ((value >> 16) & 0xFFFF) as f32);
                let button = if code == 4 {
                    PointerButton::Secondary
                } else {
                    PointerButton::Primary
                };
                let modifiers = if code == 5 { ctrl } else { Modifiers::NONE };
                input.events.push(Event::ModifiersChanged(modifiers));
                input.events.push(Event::PointerMoved(pos));
                if code != 6 {
                    for pressed in [true, false] {
                        input.events.push(Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers,
                        });
                    }
                }
            }
            7 => {
                let output = qa.root.join(format!("egui-{value}.png"));
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                    egui::ScreenshotCallback::new(move |image| {
                        std::thread::spawn(move || {
                            let pixels: Vec<_> = image
                                .pixels()
                                .iter()
                                .flat_map(|pixel| pixel.to_array())
                                .collect();
                            let temporary = output.with_extension("tmp");
                            image::save_buffer_with_format(
                                &temporary,
                                &pixels,
                                image.width() as u32,
                                image.height() as u32,
                                image::ColorType::Rgba8,
                                image::ImageFormat::Png,
                            )
                            .expect("write OpenGL screenshot");
                            std::fs::rename(temporary, output).expect("publish OpenGL screenshot");
                        });
                    }),
                ));
            }
            8 => {
                input.events.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, value as f32),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                });
            }
            9 | 10 => {
                let pos = Pos2::new((value & 0xFFFF) as f32, ((value >> 16) & 0xFFFF) as f32);
                input.events.push(Event::PointerMoved(pos));
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: code == 9,
                    modifiers: Modifiers::NONE,
                });
            }
            _ => panic!("unknown QA message: {code}"),
        }
    }
}

pub fn publish(app: &YexApp, revision: isize) {
    let Some(qa) = QA.get() else { return };
    let ctx = &app.ctx;
    let palette = app.palette.as_ref().map(|state| {
        let id = egui::Id::unique("yex_palette_query");
        let edit = ctx.read_response(id);
        let card = ctx.memory(|mem| mem.area_rect(egui::Id::unique("yex_palette_card")));
        json!({
            "count": state.filtered.len(),
            "query": state.query,
            "focus": edit.as_ref().is_some_and(egui::Response::has_focus),
            "edit": edit.map(|response| rect(response.rect)),
            "card": card.map(rect),
        })
    });
    let layers: Vec<_> = ctx.memory(|mem| mem.layer_ids().collect());
    let mut labels = Vec::new();
    ctx.graphics(|graphics| {
        for layer in layers {
            if let Some(list) = graphics.get(layer) {
                for clipped in list.all_entries() {
                    if let egui::epaint::Shape::Text(text) = &clipped.shape {
                        let bounds = clipped
                            .clip_rect
                            .intersect(text.galley.rect.translate(text.pos.to_vec2()));
                        if bounds.is_positive() {
                            labels.push(json!([
                                text.galley.text(),
                                bounds.center().x,
                                bounds.center().y,
                                layer.order as u8
                            ]));
                        }
                    }
                }
            }
        }
    });
    let tab = app.active();
    let file_input = match &app.dialog {
        Some(Dialog::NewNotepadFile { input, .. }) => Some(input),
        _ => None,
    };
    let address_error = match &app.dialog {
        Some(Dialog::AddressError {
            requested,
            opened_parent,
        }) => Some(json!({
            "requested": requested.display().to_string(),
            "opened_parent": opened_parent.as_ref().map(|path| path.display().to_string()),
        })),
        _ => None,
    };
    let _ = qa.report.send(json!({
        "revision": revision, "labels": labels, "palette": palette, "file_input": file_input,
        "archive": tab.archive_location().map(|(_, path)| path), "trash": tab.is_recycle_bin(),
        "loading": tab.loading, "selection": tab.selected.len(), "bulk": app.bulk_rename.is_some(),
        "focus_index": tab.focus_index,
        "selected_names": tab.selected.iter().filter_map(|path| path.file_name()).map(|name| name.to_string_lossy()).collect::<Vec<_>>(),
        "ctrl": ctx.input(|input| input.modifiers.ctrl),
        "properties": app.properties.as_ref().and_then(|state| state.multi.as_ref()).is_some(),
        "address_error": address_error,
        "tab_error": tab.error,
        "entries_count": tab.entries.len(),
        "current_dir": tab.current_dir().map(|path| path.display().to_string()),
    }));
}

fn rect(rect: egui::Rect) -> [f32; 4] {
    [rect.left(), rect.top(), rect.right(), rect.bottom()]
}
