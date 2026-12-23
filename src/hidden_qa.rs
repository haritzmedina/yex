use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, mpsc};

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, RawInput};
use serde_json::json;

use crate::app::YexApp;
use crate::ui::modals::Dialog;

pub const MESSAGE: u32 = 0x8000 + 0x79;
static QA: OnceLock<Qa> = OnceLock::new();

struct Qa {
    root: PathBuf,
    input: Mutex<VecDeque<(usize, isize)>>,
    report: mpsc::Sender<serde_json::Value>,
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
                    38 => Key::ArrowUp,
                    40 => Key::ArrowDown,
                    65 => Key::A,
                    67 => Key::C,
                    75 => Key::K,
                    76 => Key::L,
                    90 => Key::Z,
                    113 => Key::F2,
                    _ => panic!("unknown QA key: {value}"),
                };
                let modifiers = if value & 0x100 != 0 {
                    ctrl
                } else {
                    Modifiers::NONE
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
