use super::*;
use serde_json::Value;
use std::io::Write;
use std::os::windows::process::CommandExt;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, SelectObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongW, GetWindowRect, HTTOP, IsZoomed, PostMessageW, SMTO_ABORTIFHUNG,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SendMessageTimeoutW, SetWindowPos, WM_CLOSE,
    WM_NCHITTEST, WM_NULL, WM_SYSCOMMAND, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_THICKFRAME,
};

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: Hwnd, hdc: Handle, flags: u32) -> Bool;
    fn GetThreadDesktop(thread: u32) -> Hdesk;
    fn SetThreadDesktop(desktop: Hdesk) -> Bool;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetExitCodeProcess(process: Handle, code: *mut u32) -> Bool;
    fn GetCurrentThreadId() -> u32;
}

const QA_MSG: u32 = 0x8000 + 0x79;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct DesktopThread(Hdesk);

impl DesktopThread {
    fn attach(desktop: Hdesk) -> Self {
        let original = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        assert_ne!(
            unsafe { SetThreadDesktop(desktop) },
            0,
            "SetThreadDesktop: {}",
            std::io::Error::last_os_error()
        );
        Self(original)
    }
}

impl Drop for DesktopThread {
    fn drop(&mut self) {
        assert_ne!(unsafe { SetThreadDesktop(self.0) }, 0);
    }
}

struct Sandbox(PathBuf);

impl Sandbox {
    fn create() -> Self {
        let path = std::env::temp_dir().join("yex_qa_sandbox");
        fs::create_dir(&path).expect("create a fresh QA sandbox");
        let sandbox = Self(path);
        let root = sandbox.0.join("files");
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Proyecto con espacios")).unwrap();
        let pins = [root.join("Zebra uno"), root.join("Zebra dos")];
        for pin in &pins {
            fs::create_dir(pin).unwrap();
        }
        let pins = serde_json::to_string(&pins).unwrap();
        fs::write(
            sandbox.0.join("config.toml"),
            format!(
                r#"language = "es"
auto_check_updates = false
restore_session = false
hide_known_extensions = false
favorites = {pins}
"#
            ),
        )
        .unwrap();
        for (name, data) in [
            ("notas.txt", "contenido original"),
            ("main.rs", "fn main() {}"),
            ("lote-a.txt", "A"),
            ("lote-b.txt", "B"),
        ] {
            fs::write(root.join(name), data).unwrap();
        }
        image::RgbImage::from_pixel(24, 24, image::Rgb([17, 127, 207]))
            .save(root.join("foto.png"))
            .unwrap();
        let ffmpeg = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=32x32:d=0.1",
                "-c:v",
                "mpeg4",
                "-y",
            ])
            .arg(root.join("video.mp4"))
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("ffmpeg is required to generate the video fixture");
        assert!(
            ffmpeg.status.success(),
            "ffmpeg: {}",
            String::from_utf8_lossy(&ffmpeg.stderr)
        );
        let mut zip = zip::ZipWriter::new(File::create(root.join("archivo.zip")).unwrap());
        zip.start_file(
            "interna/anidada/documento.txt",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"contenido ZIP").unwrap();
        zip.finish().unwrap();
        sandbox
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("QA cleanup {}: {error}", self.0.display());
        }
    }
}

struct UiDriver<'a> {
    window: Hwnd,
    root: &'a Path,
    revision: isize,
}

impl UiDriver<'_> {
    fn post(&self, code: usize, value: isize) {
        assert_ne!(unsafe { PostMessageW(self.window, QA_MSG, code, value) }, 0);
    }

    fn key(&self, vk: isize, ctrl: bool) {
        self.post(1, vk | if ctrl { 0x100 } else { 0 });
    }

    fn key_mod(&self, vk: isize, ctrl: bool, shift: bool) {
        let mut value = vk;
        if ctrl {
            value |= 0x100;
        }
        if shift {
            value |= 0x200;
        }
        self.post(1, value);
    }

    fn pointer_down(&self, x: f32, y: f32) {
        self.post(9, pointer_position(x, y));
    }

    fn pointer_move(&self, x: f32, y: f32) {
        self.post(6, pointer_position(x, y));
    }

    fn pointer_up(&self, x: f32, y: f32) {
        self.post(10, pointer_position(x, y));
    }

    fn text(&self, text: &str) {
        for ch in text.chars() {
            self.post(2, ch as isize);
        }
    }

    fn replace_text(&self, text: &str) {
        self.key(65, true);
        self.key(8, false);
        self.text(text);
    }

    fn click(&mut self, frame: &Value, label: &str, action: usize) {
        let point = frame["labels"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|entry| entry[0] == label)
            .unwrap_or_else(|| panic!("missing label «{label}»: {}", frame["labels"]));
        let x = point[1].as_f64().unwrap().round() as isize;
        let y = point[2].as_f64().unwrap().round() as isize;
        let position = (y << 16) | x;
        self.post(6, position);
        self.frame();
        self.post(action, position);
    }

    fn capture(&mut self, path: &Path) {
        if capture_window(self.window, path) {
            return;
        }
        self.revision += 1;
        let output = self.root.join(format!("egui-{}.png", self.revision));
        self.post(7, self.revision);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(png) = image::open(&output) {
                let png = png.into_rgb8();
                if !has_content(png.as_raw(), png.width() as usize, png.height() as usize) {
                    break;
                }
                fs::copy(&output, path).unwrap();
                println!("OpenGL framebuffer: {}", path.display());
                return;
            }
            self.frame();
            thread::sleep(Duration::from_millis(50));
        }
        println!("No usable PNG for {}", path.display());
    }

    fn frame(&mut self) -> Value {
        self.revision += 1;
        self.post(0, self.revision);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(bytes) = fs::read(self.root.join("snapshot.json"))
                && let Ok(frame) = serde_json::from_slice::<Value>(&bytes)
                && frame["revision"] == self.revision
            {
                return frame;
            }
            thread::sleep(Duration::from_millis(12));
        }
        panic!(
            "no response for frame {} (check hidden-qa release build)",
            self.revision
        );
    }

    fn until(&mut self, reason: &str, predicate: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let frame = self.frame();
            if predicate(&frame) {
                return frame;
            }
            assert!(Instant::now() < deadline, "{reason}: {frame}");
            thread::sleep(Duration::from_millis(35));
        }
    }
}

fn label(frame: &Value, text: &str) -> bool {
    frame["labels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry[0] == text)
}

fn pointer_position(x: f32, y: f32) -> isize {
    let x = (x.round() as isize) & 0xFFFF;
    let y = (y.round() as isize) & 0xFFFF;
    (y << 16) | x
}

fn window_rect(window: Hwnd) -> RECT {
    let mut bounds = RECT::default();
    assert_ne!(unsafe { GetWindowRect(window, &mut bounds) }, 0);
    bounds
}

fn send(window: Hwnd, message: u32, param: isize) -> usize {
    let mut result = 0;
    assert_ne!(
        unsafe {
            SendMessageTimeoutW(
                window,
                message,
                0,
                param,
                SMTO_ABORTIFHUNG,
                1500,
                &mut result,
            )
        },
        0,
        "window message {message:#x} timed out"
    );
    result
}

fn has_content(pixels: &[u8], width: usize, height: usize) -> bool {
    let edge_x = width / 20;
    let edge_y = height / 20;
    let mut colors = std::collections::HashSet::new();
    for row in pixels
        .chunks_exact(width * 3)
        .skip(edge_y)
        .take(height - 2 * edge_y)
    {
        for color in row.chunks_exact(3).skip(edge_x).take(width - 2 * edge_x) {
            colors.insert(color);
            if colors.len() >= 16 {
                return true;
            }
        }
    }
    false
}

fn capture_window(window: Hwnd, path: &Path) -> bool {
    let bounds = window_rect(window);
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    assert!(width > 0 && height > 0 && width <= 8192 && height <= 8192);
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    let mut bits = ptr::null_mut();
    let (rendered, pixels) = unsafe {
        let dc = CreateCompatibleDC(ptr::null_mut());
        assert!(!dc.is_null());
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(dc);
            panic!("CreateDIBSection: {}", std::io::Error::last_os_error());
        }
        let previous = SelectObject(dc, bitmap);
        let rendered = PrintWindow(window, dc, 2) != 0; // PW_RENDERFULLCONTENT
        let pixels = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (width * height) as usize)
            .iter()
            .flat_map(|&[b, g, r, _]| [r, g, b])
            .collect::<Vec<_>>();
        SelectObject(dc, previous);
        DeleteObject(bitmap);
        DeleteDC(dc);
        (rendered, pixels)
    };
    let nonblack = pixels
        .chunks_exact(3)
        .filter(|pixel| pixel.iter().any(|&value| value != 0))
        .count();
    let useful = rendered && has_content(&pixels, width as usize, height as usize);
    if useful {
        image::save_buffer(
            path,
            &pixels,
            width as u32,
            height as u32,
            image::ColorType::Rgb8,
        )
        .unwrap();
    }
    println!(
        "PrintWindow {}: ok={rendered}, nonblack={nonblack}, saved={useful}",
        path.display()
    );
    useful
}

#[test]
#[ignore = "requires a hidden desktop and a --release --features hidden-qa executable"]
fn end_to_end_hidden_desktop() {
    let sandbox = Sandbox::create();
    let root = &sandbox.0;
    let files = root.join("files");
    let exe = std::env::var_os("YEX_QA_EXE").map_or_else(release_exe_path, PathBuf::from);
    let name = "yex_qa_hidden";
    let mut desktop = HiddenDesktop::create(name);
    let started = Instant::now();
    let process = LaunchedProcess::spawn_with_args(
        &exe,
        &[OsStr::new("--qa-hidden"), root.as_os_str()],
        &mut desktop,
    );
    let desktop_thread = DesktopThread::attach(desktop.handle);
    let deadline = started + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = desktop.visible_window(process.pid) {
            break window;
        }
        let status = unsafe { WaitForSingleObject(process.handle, 0) };
        let mut code = 0;
        unsafe { GetExitCodeProcess(process.handle, &mut code) };
        assert!(
            status != 0 && Instant::now() < deadline,
            "hidden yex failed to start, exit={code}"
        );
        thread::sleep(Duration::from_millis(30));
    };
    let style = unsafe { GetWindowLongW(window, GWL_STYLE) } as u32;
    let required = WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX;
    assert_eq!(
        style & required,
        required,
        "style={style:#x}: {}",
        std::io::Error::last_os_error()
    );
    let bounds = window_rect(window);
    assert!(bounds.right - bounds.left >= 1000 && bounds.bottom - bounds.top >= 560);
    send(window, WM_NULL, 0);
    println!(
        "Hidden HWND {:.1} ms, {}×{}, style={style:#x}",
        started.elapsed().as_secs_f64() * 1000.0,
        bounds.right - bounds.left,
        bounds.bottom - bounds.top
    );

    let mut ui = UiDriver {
        window,
        root,
        revision: 0,
    };
    ui.until("initial folder and titlebar", |f| {
        label(f, "archivo.zip") && label(f, "ACCESOS RÁPIDOS")
    });
    thread::sleep(Duration::from_secs(2));
    let idle = Instant::now();
    let cpu_before = process.cpu_time_100ns();
    thread::sleep(Duration::from_secs(3));
    let cpu_percent =
        (process.cpu_time_100ns() - cpu_before) as f64 / 100_000.0 / idle.elapsed().as_secs_f64();
    let (working, private) = process.memory_mb();
    println!(
        "Idle for 3s: CPU {:.3}% of one core, working set {:.2} MiB, private {:.2} MiB",
        cpu_percent, working, private
    );
    assert!(cpu_percent < 0.30);
    let report = std::env::temp_dir()
        .join("yex_qa_reports")
        .join(format!("run-{}", std::process::id()));
    fs::create_dir_all(&report).unwrap();
    println!("Reports: {}", report.display());
    ui.capture(&report.join("01-initial.png"));

    // Native resize hit testing, resize and maximize while the desktop stays inactive.
    let top = bounds.top + 2;
    let middle = bounds.left + (bounds.right - bounds.left) / 2;
    let point = (u32::from(top as u16) << 16) | u32::from(middle as u16);
    assert_eq!(send(window, WM_NCHITTEST, point as isize), HTTOP as usize);
    assert_ne!(
        unsafe {
            SetWindowPos(
                window,
                ptr::null_mut(),
                0,
                0,
                1080,
                650,
                SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
            )
        },
        0
    );
    assert_eq!(window_rect(window).right - window_rect(window).left, 1080);
    const SC_MAXIMIZE: usize = 0xF030;
    const SC_RESTORE: usize = 0xF120;
    assert_ne!(
        unsafe { PostMessageW(window, WM_SYSCOMMAND, SC_MAXIMIZE, 0) },
        0
    );
    ui.until(
        "maximize",
        |f| unsafe { IsZoomed(window) != 0 } && label(f, "ACCESOS RÁPIDOS"),
    );
    ui.capture(&report.join("02-maximized.png"));
    assert_ne!(
        unsafe { PostMessageW(window, WM_SYSCOMMAND, SC_RESTORE, 0) },
        0
    );
    ui.until("restore", |_| unsafe { IsZoomed(window) == 0 });

    ui.key(75, true);
    let full = ui.until("Ctrl+K focus", |f| f["palette"]["focus"] == true);
    assert!(full["palette"]["count"].as_u64().unwrap() >= 10);
    ui.capture(&report.join("03-palette.png"));
    ui.text("Zebra");
    let small = ui.until("filtered palette", |f| f["palette"]["query"] == "Zebra");
    assert_eq!(small["palette"]["count"], 2);
    ui.replace_text("");
    let restored = ui.until("unfiltered palette", |f| f["palette"]["query"] == "");
    assert_eq!(restored["palette"]["card"], full["palette"]["card"]);
    assert_eq!(restored["palette"]["edit"], full["palette"]["edit"]);
    let height = |view: &Value, item: &str| {
        let r = &view["palette"][item];
        r[3].as_f64().unwrap() - r[1].as_f64().unwrap()
    };
    assert!(height(&full, "card") > height(&small, "card") + 100.0);
    assert!(height(&full, "edit") > 20.0);
    println!(
        "Palette live counts {} → {} → {}, height {:.0} → {:.0} → {:.0}, edit {:.0}",
        full["palette"]["count"],
        small["palette"]["count"],
        restored["palette"]["count"],
        height(&full, "card"),
        height(&small, "card"),
        height(&restored, "card"),
        height(&full, "edit")
    );
    ui.key(27, false);
    ui.until("close palette", |f| f["palette"].is_null());

    ui.key(75, true);
    ui.until("palette focus for creating a file", |f| {
        f["palette"]["focus"] == true
    });
    ui.text("nuevo archivo de texto");
    ui.until("creation command", |f| {
        f["palette"]["query"] == "nuevo archivo de texto"
            && f["palette"]["count"].as_u64().unwrap() > 0
    });
    ui.key(13, false);
    ui.until("suggest a unique name", |f| {
        f["file_input"] == "notas2.txt" && label(f, "notas2.txt")
    });
    ui.replace_text("notas.txt");
    ui.until("type existing file name", |f| {
        f["file_input"] == "notas.txt"
    });
    ui.key(13, false);
    ui.until("inline duplicate error", |f| {
        f["file_input"] == "notas.txt" && label(f, "Ya existe en la carpeta")
    });
    assert_eq!(
        fs::read(files.join("notas.txt")).unwrap(),
        b"contenido original"
    );
    ui.capture(&report.join("duplicate-file.png"));
    ui.key(27, false);
    let mut frame = ui.until("close create dialog", |f| f["file_input"].is_null());

    for (name, expect) in [
        ("Proyecto con espacios", [true, false, false, true]),
        ("main.rs", [true, true, false, false]),
        ("video.mp4", [false, false, true, false]),
    ] {
        ui.click(&frame, name, 4);
        frame = ui.until("context menu and footer", |f| {
            label(f, "Propiedades") && label(f, "7-Zip")
        });
        for (text, visible) in [
            "Abrir con VS Code",
            "Editar con Notepad++",
            "VLC",
            "Abrir en Terminal",
        ]
        .into_iter()
        .zip(expect)
        {
            assert_eq!(label(&frame, text), visible, "{name}: {text}");
        }
        ui.capture(&report.join(format!("menu-{name}.png")));
        ui.key(27, false);
        frame = ui.until("dismiss entry context menu", |f| !label(f, "7-Zip"));
    }

    ui.click(&frame, "lote-a.txt", 3);
    frame = ui.until("one entry selected", |f| {
        f["selected_names"] == serde_json::json!(["lote-a.txt"])
    });
    ui.click(&frame, "lote-b.txt", 5);
    frame = ui.until("two entries selected", |f| f["selection"] == 2);
    ui.click(&frame, "lote-a.txt", 4);
    frame = ui.until("multi context menu", |f| {
        label(f, "7-Zip") && label(f, "Analizar con Windows Defender")
    });
    for text in [
        "Abrir",
        "Abrir con VS Code",
        "Editar con Notepad++",
        "VLC",
        "Abrir en Terminal",
    ] {
        assert!(
            !label(&frame, text),
            "unexpected multi-selection action {text}"
        );
    }
    ui.capture(&report.join("04-multi-menu.png"));
    ui.click(&frame, "Propiedades", 3);
    ui.until("combined properties", |f| f["properties"] == true);
    ui.key(27, false);
    ui.frame();
    ui.key(113, false);
    frame = ui.until("bulk rename", |f| {
        f["bulk"] == true && label(f, "Renombrado masivo")
    });
    ui.capture(&report.join("05-bulk-rename.png"));
    ui.click(&frame, "Buscar y reemplazar", 3);
    frame = ui.until("exclusive find/replace mode", |f| {
        label(f, "Reemplazar") && !label(f, "Nombre base")
    });
    ui.click(&frame, "Renombrar todos", 3);
    frame = ui.until("exclusive numbering mode", |f| {
        label(f, "Nombre base") && !label(f, "Reemplazar")
    });
    ui.click(&frame, "Ej. Vacaciones", 3);
    ui.frame();
    ui.replace_text("LoteQA");
    frame = ui.until("parentheses preview", |f| label(f, "LoteQA (1).txt"));
    ui.click(&frame, "Nombre - 1", 3);
    frame = ui.until("dash preview", |f| label(f, "LoteQA - 1.txt"));
    ui.click(&frame, "Nombre1", 3);
    frame = ui.until("plain numbering preview", |f| {
        label(f, "LoteQA1.txt") && label(f, "LoteQA2.txt")
    });
    ui.click(&frame, "Aplicar", 3);
    ui.until("batch renamed", |_| {
        files.join("LoteQA1.txt").is_file() && files.join("LoteQA2.txt").is_file()
    });
    ui.key(90, true);
    frame = ui.until("batch undo", |f| {
        label(f, "lote-a.txt")
            && label(f, "lote-b.txt")
            && files.join("lote-a.txt").is_file()
            && files.join("lote-b.txt").is_file()
    });
    assert_eq!(fs::read(files.join("lote-a.txt")).unwrap(), b"A");
    assert_eq!(fs::read(files.join("lote-b.txt")).unwrap(), b"B");

    ui.click(&frame, "archivo.zip", 3);
    ui.frame();
    ui.key(13, false);
    frame = ui.until("ZIP root", |f| f["archive"] == "" && label(f, "interna"));
    ui.click(&frame, "interna", 3);
    ui.frame();
    ui.key(13, false);
    frame = ui.until("ZIP folder", |f| {
        f["archive"] == "interna" && label(f, "anidada")
    });
    ui.capture(&report.join("06-zip.png"));
    ui.click(&frame, "Papelera", 3);
    ui.until("integrated Recycle Bin", |f| {
        f["trash"] == true && f["loading"] == false
    });

    // Resolución inteligente de rutas: Caso C (elemento inexistente con padre
    // existente) y Caso D (ruta y padre inexistentes) con modal limpio.
    ui.key(76, true);
    ui.frame();
    ui.replace_text(&files.display().to_string());
    ui.frame();
    ui.key(13, false);
    ui.until("back to files via address bar", |f| {
        f["current_dir"] == serde_json::json!(files.display().to_string())
            && f["loading"] == false
            && label(f, "archivo.zip")
    });

    let parent = files.join("Proyecto con espacios");
    let missing_with_parent = parent.join("archivo_inexistente_qa.txt");
    ui.key(76, true);
    ui.frame();
    ui.replace_text(&missing_with_parent.display().to_string());
    ui.frame();
    ui.key(13, false);
    let case_c = ui.until("Case C opens parent and address error modal", |f| {
        !f["address_error"].is_null()
            && f["address_error"]["requested"]
                == serde_json::json!(missing_with_parent.display().to_string())
            && f["address_error"]["opened_parent"]
                == serde_json::json!(parent.display().to_string())
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["loading"] == false
            && f["tab_error"].is_null()
    });
    assert!(label(&case_c, "Ruta no encontrada"));
    assert!(label(&case_c, "Aceptar"));
    let case_c_entries = case_c["entries_count"].as_u64().unwrap();
    ui.key(27, false);
    let case_c_closed = ui.until("Case C closes address error with Esc", |f| {
        f["address_error"].is_null()
            && !label(f, "Ruta no encontrada")
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["entries_count"] == case_c_entries
            && f["tab_error"].is_null()
    });
    assert!(!label(&case_c_closed, "Ruta no encontrada"));

    let missing_everywhere = files
        .join("carpeta_inexistente_qa")
        .join("archivo_inexistente_qa.txt");
    ui.key(76, true);
    ui.frame();
    ui.replace_text(&missing_everywhere.display().to_string());
    ui.frame();
    ui.key(13, false);
    let case_d = ui.until("Case D keeps view and shows address error modal", |f| {
        !f["address_error"].is_null()
            && f["address_error"]["requested"]
                == serde_json::json!(missing_everywhere.display().to_string())
            && f["address_error"]["opened_parent"].is_null()
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["entries_count"] == case_c_entries
            && f["tab_error"].is_null()
    });
    assert!(label(&case_d, "Ruta no encontrada"));
    ui.key(13, false);
    let case_d_closed = ui.until("Case D closes address error with Enter", |f| {
        f["address_error"].is_null()
            && !label(f, "Ruta no encontrada")
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["entries_count"] == case_c_entries
            && f["tab_error"].is_null()
    });
    assert!(!label(&case_d_closed, "Ruta no encontrada"));

    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    assert_eq!(
        unsafe { WaitForSingleObject(process.handle, 5000) },
        0,
        "graceful exit"
    );
    let mut code = 1;
    assert_ne!(unsafe { GetExitCodeProcess(process.handle, &mut code) }, 0);
    assert_eq!(code, 0);
    drop(process);
    drop(desktop_thread);
    drop(desktop);
    drop(sandbox);
    assert!(!std::env::temp_dir().join("yex_qa_sandbox").exists());
    println!("Clean shutdown, hidden desktop closed and sandbox removed.");
}

#[test]
#[ignore = "requires an installed Code.exe via YEX_QA_VSCODE and an interactive Windows session"]
fn real_code_exe_opens_a_folder_on_hidden_desktop() {
    let code =
        PathBuf::from(std::env::var_os("YEX_QA_VSCODE").expect("set YEX_QA_VSCODE to Code.exe"));
    assert!(code.is_file());
    let sandbox = Sandbox::create();
    let folder = sandbox.0.join("files").join("Proyecto con espacios");
    let profile = sandbox.0.join("vscode-profile");
    let extensions = sandbox.0.join("vscode-extensions");
    fs::create_dir_all(profile.join("User")).unwrap();
    fs::write(
        profile.join("User/settings.json"),
        r#"{
        "telemetry.telemetryLevel": "off",
        "update.mode": "none",
        "security.workspace.trust.enabled": false,
        "workbench.startupEditor": "none"
    }"#,
    )
    .unwrap();
    let mut desktop = HiddenDesktop::create("yex_qa_hidden");
    let code = LaunchedProcess::spawn_with_args(
        &code,
        &[
            OsStr::new("--user-data-dir"),
            profile.as_os_str(),
            OsStr::new("--extensions-dir"),
            extensions.as_os_str(),
            OsStr::new("--disable-extensions"),
            OsStr::new("--new-window"),
            folder.as_os_str(),
        ],
        &mut desktop,
    );
    let desktop_thread = DesktopThread::attach(desktop.handle);
    let deadline = Instant::now() + Duration::from_secs(25);
    let window = loop {
        if let Some(window) = desktop.window_with_title(code.pid, "Proyecto con espacios") {
            break window;
        }
        assert!(
            Instant::now() < deadline,
            "Code.exe did not display the test folder title"
        );
        thread::sleep(Duration::from_millis(50));
    };
    println!("Code.exe showed «Proyecto con espacios» within winsta0\\yex_qa_hidden.");
    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    assert_eq!(unsafe { WaitForSingleObject(code.handle, 8000) }, 0);
    drop(code);
    drop(desktop_thread);
}

#[test]
#[ignore = "captures v1.3.0 release screenshots and verifies Settings update status"]
fn capture_v130_screenshots() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let sandbox_root = std::env::temp_dir().join(format!("yex_v130_shots_{}", std::process::id()));
    let _ = fs::remove_dir_all(&sandbox_root);
    fs::create_dir_all(&sandbox_root).unwrap();
    fs::write(
        sandbox_root.join("config.toml"),
        "language = \"es\"\ntheme = \"dark\"\nauto_check_updates = false\nrestore_session = false\nhide_known_extensions = false\n",
    )
    .unwrap();

    let exe = std::env::var_os("YEX_QA_EXE").map_or_else(release_exe_path, PathBuf::from);
    let mut desktop = HiddenDesktop::create("yex_qa_hidden");
    let process = LaunchedProcess::spawn_with_args(
        &exe,
        &[
            OsStr::new("--qa-hidden"),
            sandbox_root.as_os_str(),
            repo_root.as_os_str(),
        ],
        &mut desktop,
    );
    let desktop_thread = DesktopThread::attach(desktop.handle);
    let deadline = Instant::now() + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = desktop.visible_window(process.pid) {
            break window;
        }
        assert!(Instant::now() < deadline, "hidden yex failed to start");
        thread::sleep(Duration::from_millis(30));
    };

    let mut ui = UiDriver {
        window,
        root: &sandbox_root,
        revision: 0,
    };
    ui.until("repo folder loaded", |f| {
        label(f, "Cargo.toml") && label(f, "ACCESOS RÁPIDOS")
    });
    thread::sleep(Duration::from_millis(500));
    ui.frame();

    let report = std::env::temp_dir()
        .join("yex_qa_reports")
        .join("v130-shots");
    fs::create_dir_all(&report).unwrap();

    // 1. Dark mode screenshot (README + Store)
    let dark_shot = repo_root.join("docs").join("screenshots").join("yex-dark.png");
    ui.capture(&dark_shot);
    let store_dir = repo_root.join("dist").join("store-submission");
    fs::copy(&dark_shot, store_dir.join("01-dark-mode.png")).unwrap();
    fs::copy(&dark_shot, store_dir.join("es").join("01-dark-mode.png")).unwrap();

    // 2. Open Settings via Ctrl+K -> "Abrir ajustes" -> Enter
    ui.key(75, true);
    ui.until("palette open", |f| f["palette"]["focus"] == true);
    ui.text("Abrir ajustes");
    ui.until("settings command", |f| {
        f["palette"]["query"] == "Abrir ajustes" && f["palette"]["count"].as_u64().unwrap() > 0
    });
    ui.key(13, false);
    let mut frame = ui.until("settings modal open", |f| {
        label(f, "Apariencia") && label(f, "Actualizaciones")
    });

    // 3. Settings -> Updates: click "Buscar actualizaciones ahora" and verify single status
    ui.click(&frame, "Actualizaciones", 3);
    frame = ui.until("updates section", |f| {
        label(f, "Buscar actualizaciones ahora")
    });
    ui.click(&frame, "Buscar actualizaciones ahora", 3);
    ui.until("update check started", |f| {
        label(f, "Comprobando...") || label(f, "Estás en la última versión.")
    });
    ui.until("update check finished", |f| {
        !label(f, "Comprobando...") && !label(f, "Buscando actualizaciones...")
    });
    thread::sleep(Duration::from_millis(200));
    frame = ui.frame();
    let count_up_to_date = frame["labels"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry[0] == "Estás en la última versión.")
        .count();
    assert!(
        count_up_to_date <= 1,
        "update status must not be duplicated in Settings (found {count_up_to_date})"
    );
    ui.capture(&report.join("settings-updates.png"));

    // 4. Switch to Appearance: verify update status does NOT leak to footer
    ui.click(&frame, "Apariencia", 3);
    frame = ui.until("appearance section", |f| label(f, "Claro") && label(f, "Oscuro"));
    assert!(
        !label(&frame, "Estás en la última versión."),
        "update status must not remain visible in Appearance section"
    );
    let settings_shot = store_dir.join("03-settings-or-properties.png");
    ui.capture(&settings_shot);
    fs::copy(&settings_shot, store_dir.join("es").join("03-settings.png")).unwrap();
    fs::copy(&settings_shot, report.join("settings-appearance.png")).unwrap();

    // 5. Switch to Light mode, close Settings, capture light screenshot
    ui.click(&frame, "Claro", 3);
    ui.frame();
    ui.key(27, false);
    ui.until("settings closed", |f| !label(f, "Actualizaciones"));
    thread::sleep(Duration::from_millis(300));
    ui.frame();
    let light_shot = store_dir.join("02-light-mode.png");
    ui.capture(&light_shot);
    fs::copy(&light_shot, store_dir.join("es").join("02-light-mode.png")).unwrap();

    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    assert_eq!(unsafe { WaitForSingleObject(process.handle, 5000) }, 0);
    drop(process);
    drop(desktop_thread);
    drop(desktop);
    let _ = fs::remove_dir_all(&sandbox_root);
    println!("v1.3.0 screenshots captured and Settings verified cleanly.");
}

#[test]
#[ignore = "v1.4.0 hidden-desktop visual QA: narrow resize, large icons, details, quick access, idle CPU"]
fn v140_visual_qa() {
    let sandbox = Sandbox::create();
    let files_dir = sandbox.0.join("files");
    fs::write(
        files_dir.join("documento_financiero_trimestral_con_nombre_muy_largo_final.txt"),
        "texto largo para probar truncado a 2 lineas con elipsis",
    )
    .unwrap();

    let exe = std::env::var_os("YEX_QA_EXE").map_or_else(release_exe_path, PathBuf::from);
    let mut desktop = HiddenDesktop::create("yex_qa_hidden");
    let process = LaunchedProcess::spawn_with_args(
        &exe,
        &[
            OsStr::new("--qa-hidden"),
            sandbox.0.as_os_str(),
            files_dir.as_os_str(),
        ],
        &mut desktop,
    );
    let desktop_thread = DesktopThread::attach(desktop.handle);
    let deadline = Instant::now() + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = desktop.visible_window(process.pid) {
            break window;
        }
        assert!(Instant::now() < deadline, "hidden yex failed to start");
        thread::sleep(Duration::from_millis(30));
    };

    let mut ui = UiDriver {
        window,
        root: &sandbox.0,
        revision: 0,
    };
    ui.until("initial folder loaded", |f| {
        label(f, "notas.txt") && label(f, "ACCESOS RÁPIDOS")
    });

    let report = std::env::temp_dir()
        .join("yex_qa_reports")
        .join("v140");
    let _ = fs::remove_dir_all(&report);
    fs::create_dir_all(&report).unwrap();

    // 1. Medir CPU en reposo inicial (3 s, debe ser ~0.000%) y RAM privada inicial.
    thread::sleep(Duration::from_secs(2));
    let (working_initial, private_initial) = process.memory_mb();
    println!(
        "v1.4.0 initial RAM: working set {working_initial:.2} MiB, private {private_initial:.2} MiB"
    );
    let idle_started = Instant::now();
    let cpu_before = process.cpu_time_100ns();
    thread::sleep(Duration::from_secs(3));
    let cpu_after = process.cpu_time_100ns();
    let idle_cpu_pct = ((cpu_after.saturating_sub(cpu_before) as f64 / 10_000_000.0)
        / idle_started.elapsed().as_secs_f64())
        * 100.0;
    println!("v1.4.0 initial idle CPU (3s): {idle_cpu_pct:.3}%");
    assert!(
        idle_cpu_pct < 0.1,
        "initial idle CPU too high: {idle_cpu_pct:.3}%"
    );

    // 1b. Latencia de apertura del menú contextual sobre «Proyecto con espacios».
    let context_frame = ui.frame();
    let context_started = Instant::now();
    ui.click(&context_frame, "Proyecto con espacios", 4);
    ui.until("context menu open for latency", |f| label(f, "Propiedades"));
    let context_latency_ms = context_started.elapsed().as_secs_f64() * 1000.0;
    println!("v1.4.0 context menu latency: {context_latency_ms:.1} ms");
    assert!(
        context_latency_ms < 1000.0,
        "context menu latency too high: {context_latency_ms:.1} ms"
    );
    ui.key(27, false);
    ui.until("context menu closed after latency", |f| {
        !label(f, "Propiedades")
    });

    // 2. Vista Detalles con columnas redimensionables y navegación con flecha ↓ sin saltos ni rebote.
    let details_initial = ui.frame();
    ui.capture(&report.join("01-details.png"));
    let initial_first_row_y = details_initial["labels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e[0] == "Proyecto con espacios")
        .map(|e| e[2].as_f64().unwrap())
        .expect("first row y");
    ui.click(&details_initial, "Proyecto con espacios", 3);
    ui.until("first row selected", |f| {
        f["selected_names"] == serde_json::json!(["Proyecto con espacios"])
    });
    for _ in 0..14 {
        ui.key(40, false); // VK_DOWN
        ui.frame();
    }
    let details_after_down = ui.until("last row selected", |f| {
        f["selected_names"] == serde_json::json!(["video.mp4"])
    });
    let after_first_row_y = details_after_down["labels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e[0] == "Proyecto con espacios")
        .map(|e| e[2].as_f64().unwrap())
        .expect("first row y after down nav");
    assert!(
        (after_first_row_y - initial_first_row_y).abs() < 1.5,
        "Details view scrolled unexpectedly while navigating visible rows: {initial_first_row_y} -> {after_first_row_y}"
    );
    ui.capture(&report.join("06-details-down-nav.png"));

    // 3. Redimensionar a ventana estrecha (~520x400 px lógicos escalados al DPI actual).
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(window) }.max(96);
    let scale = f64::from(dpi) / 96.0;
    let narrow_px_w = (520.0 * scale).round() as i32;
    let narrow_px_h = (400.0 * scale).round() as i32;
    assert_ne!(
        unsafe {
            SetWindowPos(
                window,
                ptr::null_mut(),
                0,
                0,
                narrow_px_w,
                narrow_px_h,
                SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
            )
        },
        0
    );
    thread::sleep(Duration::from_millis(250));
    let narrow_bounds = window_rect(window);
    let narrow_w = narrow_bounds.right - narrow_bounds.left;
    let narrow_h = narrow_bounds.bottom - narrow_bounds.top;
    println!("narrow window rect (dpi={dpi}): {narrow_w}x{narrow_h}");
    assert!(narrow_w <= narrow_px_w + 40, "narrow width not honored: {narrow_w}");
    assert!(narrow_h <= narrow_px_h + 40, "narrow height not honored: {narrow_h}");
    ui.frame();
    ui.capture(&report.join("02-narrow-520x400.png"));

    // Restaurar a tamaño amplio (1160x720 px lógicos) para vistas de iconos y ajustes.
    let wide_px_w = (1160.0 * scale).round() as i32;
    let wide_px_h = (720.0 * scale).round() as i32;
    assert_ne!(
        unsafe {
            SetWindowPos(
                window,
                ptr::null_mut(),
                0,
                0,
                wide_px_w,
                wide_px_h,
                SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
            )
        },
        0
    );
    thread::sleep(Duration::from_millis(250));
    ui.frame();

    // 4. Cambiar a Iconos grandes via Ctrl+K y medir la latencia de apertura.
    let palette_started = Instant::now();
    ui.key(75, true);
    ui.until("palette open", |f| f["palette"]["focus"] == true);
    let palette_latency_ms = palette_started.elapsed().as_secs_f64() * 1000.0;
    println!("v1.4.0 Ctrl+K palette open latency: {palette_latency_ms:.1} ms");
    assert!(
        palette_latency_ms < 1000.0,
        "Ctrl+K palette open latency too high: {palette_latency_ms:.1} ms"
    );
    ui.text("Vista: Iconos grandes");
    ui.until("large icons match", |f| {
        f["palette"]["count"].as_u64().unwrap() > 0
    });
    ui.key(13, false);
    thread::sleep(Duration::from_millis(800));
    ui.frame();
    ui.capture(&report.join("03-large-icons.png"));

    // 4b. Cambiar a Iconos gigantes via Ctrl+K para verificar miniatura real en video.mp4.
    ui.key(75, true);
    ui.until("palette open giant", |f| f["palette"]["focus"] == true);
    ui.text("Vista: Iconos gigantes");
    ui.until("giant icons match", |f| {
        f["palette"]["count"].as_u64().unwrap() > 0
    });
    ui.key(13, false);
    ui.frame();
    // video.mp4 ya está seleccionado: pulsar ↓ asegura que el scroll de Iconos gigantes lo trae a la vista.
    ui.key(40, false);
    thread::sleep(Duration::from_millis(900));
    ui.frame();
    ui.capture(&report.join("05-giant-icons.png"));

    // 4c. Copia OLE (Ctrl+C) de notas.txt tras cargar miniaturas en Iconos gigantes y
    // medición de CPU/RAM en reposo post-OLE y post-miniaturas.
    let giant_frame = ui.until("notas.txt visible in giant icons", |f| {
        label(f, "notas.txt")
    });
    ui.click(&giant_frame, "notas.txt", 3);
    ui.until("notas.txt selected for OLE copy", |f| {
        f["selected_names"] == serde_json::json!(["notas.txt"])
    });
    ui.key(67, true);
    thread::sleep(Duration::from_secs(1));
    let (_, private_after) = process.memory_mb();
    let post_started = Instant::now();
    let post_cpu_before = process.cpu_time_100ns();
    thread::sleep(Duration::from_secs(3));
    let post_cpu_after = process.cpu_time_100ns();
    let post_idle_cpu_pct = ((post_cpu_after.saturating_sub(post_cpu_before) as f64 / 10_000_000.0)
        / post_started.elapsed().as_secs_f64())
        * 100.0;
    println!("v1.4.0 post-OLE/post-thumbnails idle CPU (3s): {post_idle_cpu_pct:.3}%");
    println!(
        "v1.4.0 private RAM initial {private_initial:.2} MiB, post-thumbnails {private_after:.2} MiB"
    );
    assert!(
        post_idle_cpu_pct < 0.1,
        "post-OLE/post-thumbnails idle CPU too high: {post_idle_cpu_pct:.3}%"
    );
    assert!(
        private_after < 350.0,
        "post-thumbnails private RAM too high: {private_after:.2} MiB"
    );

    // 5. Abrir Ajustes -> Accesos rápidos via Ctrl+K y verificar los 8 elementos.
    ui.key(75, true);
    ui.until("palette open 2", |f| f["palette"]["focus"] == true);
    ui.text("Ajustes: Accesos rapidos");
    ui.until("quick access settings match", |f| {
        f["palette"]["count"].as_u64().unwrap() > 0
    });
    ui.key(13, false);
    let qa_frame = ui.until("quick access section open", |f| {
        label(f, "ACCESOS RÁPIDOS POR DEFECTO")
            && label(f, "Inicio")
            && label(f, "Escritorio")
            && label(f, "Descargas")
            && label(f, "Documentos")
            && label(f, "Imágenes")
            && label(f, "Música")
            && label(f, "Vídeos")
            && label(f, "Papelera")
    });
    assert!(label(&qa_frame, "Papelera"));
    ui.capture(&report.join("04-settings-quick-access.png"));

    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    assert_eq!(unsafe { WaitForSingleObject(process.handle, 5000) }, 0);
    drop(process);
    drop(desktop_thread);
    drop(desktop);
    drop(sandbox);
    println!("v1.4.0 visual QA passed. Screenshots in {}", report.display());
}

#[test]
#[ignore = "QA visual en escritorio oculto para resolución de barra de direcciones"]
fn address_bar_resolution_hidden_qa() {
    let sandbox = Sandbox::create();
    let files = sandbox.0.join("files");
    let exe = std::env::var_os("YEX_QA_EXE").map_or_else(release_exe_path, PathBuf::from);
    let mut desktop = HiddenDesktop::create("yex_qa_hidden");
    let process = LaunchedProcess::spawn_with_args(
        &exe,
        &[
            OsStr::new("--qa-hidden"),
            sandbox.0.as_os_str(),
            files.as_os_str(),
        ],
        &mut desktop,
    );
    let desktop_thread = DesktopThread::attach(desktop.handle);
    let deadline = Instant::now() + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = desktop.visible_window(process.pid) {
            break window;
        }
        assert!(Instant::now() < deadline, "hidden yex failed to start");
        thread::sleep(Duration::from_millis(30));
    };

    let mut ui = UiDriver {
        window,
        root: &sandbox.0,
        revision: 0,
    };
    ui.until("initial folder loaded", |f| {
        f["current_dir"] == serde_json::json!(files.display().to_string())
            && f["loading"] == false
            && label(f, "notas.txt")
    });

    // Caso C: ruta inexistente con carpeta padre existente -> navega al padre,
    // muestra modal limpio sin destruir la vista de archivos, y cierra con Esc.
    let parent = files.join("Proyecto con espacios");
    let missing_with_parent = parent.join("archivo_inexistente_qa.txt");
    ui.key(76, true);
    ui.frame();
    ui.replace_text(&missing_with_parent.display().to_string());
    ui.frame();
    ui.key(13, false);
    let case_c = ui.until("Case C opens parent and address error modal", |f| {
        !f["address_error"].is_null()
            && f["address_error"]["requested"]
                == serde_json::json!(missing_with_parent.display().to_string())
            && f["address_error"]["opened_parent"]
                == serde_json::json!(parent.display().to_string())
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["loading"] == false
            && f["tab_error"].is_null()
    });
    assert!(label(&case_c, "Ruta no encontrada"));
    assert!(label(&case_c, "Aceptar"));
    let case_c_entries = case_c["entries_count"].as_u64().unwrap();
    ui.key(27, false);
    let case_c_closed = ui.until("Case C closes address error with Esc", |f| {
        f["address_error"].is_null()
            && !label(f, "Ruta no encontrada")
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["entries_count"] == case_c_entries
            && f["tab_error"].is_null()
    });
    assert!(!label(&case_c_closed, "Ruta no encontrada"));

    // Caso D: ruta y carpeta padre inexistentes -> mantiene carpeta y vista
    // intactas, muestra modal limpio y cierra con Enter.
    let missing_everywhere = files
        .join("carpeta_inexistente_qa")
        .join("archivo_inexistente_qa.txt");
    ui.key(76, true);
    ui.frame();
    ui.replace_text(&missing_everywhere.display().to_string());
    ui.frame();
    ui.key(13, false);
    let case_d = ui.until("Case D keeps view and shows address error modal", |f| {
        !f["address_error"].is_null()
            && f["address_error"]["requested"]
                == serde_json::json!(missing_everywhere.display().to_string())
            && f["address_error"]["opened_parent"].is_null()
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["entries_count"] == case_c_entries
            && f["tab_error"].is_null()
    });
    assert!(label(&case_d, "Ruta no encontrada"));
    ui.key(13, false);
    let case_d_closed = ui.until("Case D closes address error with Enter", |f| {
        f["address_error"].is_null()
            && !label(f, "Ruta no encontrada")
            && f["current_dir"] == serde_json::json!(parent.display().to_string())
            && f["entries_count"] == case_c_entries
            && f["tab_error"].is_null()
    });
    assert!(!label(&case_d_closed, "Ruta no encontrada"));

    // Confirmar 0.000% CPU en reposo tras resolver y cerrar ambos modales.
    thread::sleep(Duration::from_secs(1));
    let idle_started = Instant::now();
    let cpu_before = process.cpu_time_100ns();
    thread::sleep(Duration::from_secs(3));
    let cpu_after = process.cpu_time_100ns();
    let idle_cpu_pct = ((cpu_after.saturating_sub(cpu_before) as f64 / 10_000_000.0)
        / idle_started.elapsed().as_secs_f64())
        * 100.0;
    println!("Address bar QA post-modal idle CPU (3s): {idle_cpu_pct:.3}%");
    assert!(
        idle_cpu_pct < 0.1,
        "post-modal idle CPU too high: {idle_cpu_pct:.3}%"
    );

    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    assert_eq!(unsafe { WaitForSingleObject(process.handle, 5000) }, 0);
    drop(process);
    drop(desktop_thread);
    drop(desktop);
    drop(sandbox);
}

#[test]
#[ignore = "QA en escritorio oculto para interacciones estilo Windows Explorer"]
fn explorer_interactions_hidden_qa() {
    let sandbox = Sandbox::create();
    let files = sandbox.0.join("files");
    for index in 1..=25 {
        fs::write(
            files.join(format!("item-{index:02}.txt")),
            format!("elemento {index}"),
        )
        .unwrap();
    }
    let marquee_dir = files.join("marquee_dir");
    fs::create_dir(&marquee_dir).unwrap();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        fs::write(marquee_dir.join(name), name).unwrap();
    }

    let exe = std::env::var_os("YEX_QA_EXE").map_or_else(release_exe_path, PathBuf::from);
    let mut desktop = HiddenDesktop::create("yex_qa_hidden");
    let process = LaunchedProcess::spawn_with_args(
        &exe,
        &[
            OsStr::new("--qa-hidden"),
            sandbox.0.as_os_str(),
            files.as_os_str(),
        ],
        &mut desktop,
    );
    let desktop_thread = DesktopThread::attach(desktop.handle);
    let deadline = Instant::now() + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = desktop.visible_window(process.pid) {
            break window;
        }
        let status = unsafe { WaitForSingleObject(process.handle, 0) };
        let mut code = 0;
        unsafe { GetExitCodeProcess(process.handle, &mut code) };
        assert!(
            status != 0 && Instant::now() < deadline,
            "hidden yex failed to start, exit={code}"
        );
        thread::sleep(Duration::from_millis(30));
    };

    let mut ui = UiDriver {
        window,
        root: &sandbox.0,
        revision: 0,
    };
    ui.until("initial folder loaded", |f| {
        f["current_dir"] == serde_json::json!(files.display().to_string())
            && f["loading"] == false
            && label(f, "item-01.txt")
    });

    // 1. Home / PageDown / PageUp selection behavior.
    ui.key_mod(36, false, false);
    ui.until("Home selects first item", |f| {
        f["focus_index"] == 0 && f["selection"] == 1
    });
    ui.key_mod(34, false, false);
    let page_down = ui.until("PageDown advances focus one page", |f| {
        f["focus_index"].as_u64().is_some_and(|index| index > 0) && f["selection"] == 1
    });
    println!(
        "Explorer interactions QA PageDown focus_index: {}",
        page_down["focus_index"]
    );
    ui.key_mod(33, false, false);
    ui.until("PageUp returns to first item", |f| {
        f["focus_index"] == 0 && f["selection"] == 1
    });

    // 2. Shift+ArrowDown extends the selection range.
    for _ in 0..2 {
        ui.key_mod(40, false, true);
        ui.frame();
    }
    ui.until("Shift+ArrowDown extends selection to three items", |f| {
        f["selection"] == 3 && f["focus_index"] == 2
    });

    // 3. Ctrl+ArrowDown moves focus without clearing the selection.
    for _ in 0..2 {
        ui.key_mod(40, true, false);
        ui.frame();
    }
    ui.until(
        "Ctrl+ArrowDown moves focus without clearing selection",
        |f| f["focus_index"] == 4 && f["selection"] == 3,
    );

    // 4. Space toggles the focused item into a discontinuous selection.
    ui.key_mod(32, false, false);
    ui.until("Space toggles focused item", |f| {
        f["focus_index"] == 4 && f["selection"] == 4
    });

    // 5. Marquee selection in a folder with four items and free space below them.
    ui.key_mod(76, true, false);
    ui.frame();
    ui.replace_text(&marquee_dir.display().to_string());
    ui.frame();
    ui.key_mod(13, false, false);
    let folder_frame = ui.until("marquee_dir loaded", |f| {
        f["current_dir"] == serde_json::json!(marquee_dir.display().to_string())
            && f["loading"] == false
            && label(f, "a.txt")
            && label(f, "d.txt")
            && f["selection"] == 0
    });
    let label_position = |frame: &Value, name: &str| -> (f32, f32) {
        let entry = frame["labels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry[0] == name)
            .unwrap_or_else(|| panic!("missing label «{name}»: {}", frame["labels"]));
        (
            entry[1].as_f64().unwrap() as f32,
            entry[2].as_f64().unwrap() as f32,
        )
    };
    let (a_x, a_y) = label_position(&folder_frame, "a.txt");
    let (_, d_y) = label_position(&folder_frame, "d.txt");
    let start_x = a_x + 80.0;
    let start_y = d_y + 90.0;
    ui.pointer_down(start_x, start_y);
    ui.frame();
    ui.pointer_move(a_x, a_y);
    ui.frame();
    ui.pointer_up(a_x, a_y);
    let marquee_frame = ui.until("marquee selects at least two items", |f| {
        f["selection"].as_u64().is_some_and(|count| count >= 2)
    });
    println!(
        "Explorer interactions QA marquee selected {} items",
        marquee_frame["selection"]
    );

    // 6. Idle CPU and private RAM metrics.
    thread::sleep(Duration::from_secs(1));
    let idle_started = Instant::now();
    let cpu_before = process.cpu_time_100ns();
    thread::sleep(Duration::from_secs(3));
    let cpu_after = process.cpu_time_100ns();
    let idle_cpu_pct = ((cpu_after.saturating_sub(cpu_before) as f64 / 10_000_000.0)
        / idle_started.elapsed().as_secs_f64())
        * 100.0;
    let (_, private_mb) = process.memory_mb();
    println!("Explorer interactions QA idle CPU (3s): {idle_cpu_pct:.3}%");
    println!("Explorer interactions QA private RAM: {private_mb:.2} MiB");
    assert!(
        idle_cpu_pct < 0.1,
        "idle CPU too high: {idle_cpu_pct:.3}%"
    );
    assert!(
        private_mb < 350.0,
        "private RAM too high: {private_mb:.2} MiB"
    );

    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    assert_eq!(
        unsafe { WaitForSingleObject(process.handle, 5000) },
        0,
        "graceful exit"
    );
    let mut code = 1;
    assert_ne!(unsafe { GetExitCodeProcess(process.handle, &mut code) }, 0);
    assert_eq!(code, 0);
    drop(process);
    drop(desktop_thread);
    drop(desktop);
    drop(sandbox);
    assert!(!std::env::temp_dir().join("yex_qa_sandbox").exists());
    println!("Explorer interactions QA completed cleanly.");
}

fn soak_palette_command(ui: &mut UiDriver, command: &str) {
    ui.key(75, true); // Ctrl+K
    ui.until("soak palette open", |f| f["palette"]["focus"] == true);
    ui.text(command);
    ui.until("soak palette match", |f| {
        f["palette"]["query"] == command && f["palette"]["count"].as_u64().unwrap_or(0) > 0
    });
    ui.key(13, false);
    ui.until("soak palette closed", |f| f["palette"].is_null());
}

fn soak_navigate_to(ui: &mut UiDriver, path: &Path, expected_label: &str) {
    ui.key(76, true); // Ctrl+L
    ui.frame();
    ui.replace_text(&path.display().to_string());
    ui.frame();
    ui.key(13, false);
    soak_wait_loaded(ui, path, expected_label);
}

fn soak_wait_loaded(ui: &mut UiDriver, path: &Path, expected_label: &str) {
    let expected = serde_json::json!(path.display().to_string());
    let marker = expected_label.to_owned();
    ui.until("soak folder loaded", move |f| {
        f["current_dir"] == expected
            && f["loading"] == false
            && label(f, &marker)
    });
}

fn soak_open_new_tab(ui: &mut UiDriver, expected_dir: &Path) {
    // El harness hidden-qa actual no mapea VK_T/VK_W; se crea la pestaña con la
    // paleta de comandos (Ctrl+K → «Nueva pestaña» → Enter) y se cierra con el
    // menú contextual de la pestaña activa.
    soak_palette_command(ui, "Nueva pestaña");
    let expected = serde_json::json!(expected_dir.display().to_string());
    ui.until("soak new tab active", move |f| {
        f["current_dir"] == expected && f["loading"] == false
    });
}

fn soak_close_active_tab(ui: &mut UiDriver, active_title: &str, expected_dir_after: &Path) {
    let frame = ui.frame();
    let position = frame["labels"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry[0] == active_title)
        .filter_map(|entry| {
            let x = entry[1].as_f64()?;
            let y = entry[2].as_f64()?;
            (y < 42.0).then_some((x as f32, y as f32))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let (x, y) = position.unwrap_or_else(|| {
        panic!(
            "missing active tab title «{active_title}»: {}",
            frame["labels"]
        )
    });
    ui.post(4, pointer_position(x, y));
    let menu = ui.until("soak tab context menu open", |f| {
        label(f, "Cerrar esta pestaña")
    });
    ui.click(&menu, "Cerrar esta pestaña", 3);
    let expected = serde_json::json!(expected_dir_after.display().to_string());
    ui.until("soak tab closed", move |f| {
        f["current_dir"] == expected
            && f["loading"] == false
            && !label(f, "Cerrar esta pestaña")
    });
}

#[test]
#[ignore = "hidden desktop soak test"]
fn hidden_qa_soak_25_tabs_and_leak_check() {
    let sandbox = Sandbox::create();
    let files = sandbox.0.join("files");
    let gallery = files.join("galeria");
    fs::create_dir(&gallery).unwrap();
    let albums: Vec<PathBuf> = (0..25)
        .map(|album_index| {
            let album = gallery.join(format!("album_{album_index:02}"));
            fs::create_dir(&album).unwrap();
            for image_index in 0..8 {
                let color = image::Rgb([
                    ((37 + album_index * 29 + image_index * 11) % 256) as u8,
                    ((73 + album_index * 17 + image_index * 23) % 256) as u8,
                    ((109 + album_index * 13 + image_index * 31) % 256) as u8,
                ]);
                image::RgbImage::from_pixel(160, 120, color)
                    .save(album.join(format!("foto_{image_index:02}.png")))
                    .unwrap();
            }
            album
        })
        .collect();

    let exe = std::env::var_os("YEX_QA_EXE").map_or_else(release_exe_path, PathBuf::from);
    let mut desktop = HiddenDesktop::create("yex_qa_hidden");
    let process = LaunchedProcess::spawn_with_args(
        &exe,
        &[
            OsStr::new("--qa-hidden"),
            sandbox.0.as_os_str(),
            files.as_os_str(),
        ],
        &mut desktop,
    );
    let desktop_thread = DesktopThread::attach(desktop.handle);
    let deadline = Instant::now() + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = desktop.visible_window(process.pid) {
            break window;
        }
        assert!(Instant::now() < deadline, "hidden yex failed to start");
        thread::sleep(Duration::from_millis(30));
    };

    let mut ui = UiDriver {
        window,
        root: &sandbox.0,
        revision: 0,
    };
    let files_json = serde_json::json!(files.display().to_string());
    ui.until("soak initial folder loaded", |f| {
        f["current_dir"] == files_json
            && f["loading"] == false
            && label(f, "Proyecto con espacios")
            && label(f, "notas.txt")
    });
    // Deja terminar el arranque diferido (unidades, integraciones, pins) antes
    // de fijar la línea base estable.
    thread::sleep(Duration::from_millis(1500));

    let (baseline_gdi, baseline_user) = process.gui_objects();
    let baseline_handles = process.handle_count();
    let baseline_threads = count_process_threads(process.pid);
    let (_, baseline_private_mb) = process.memory_mb();

    for album in albums.iter().take(25) {
        soak_open_new_tab(&mut ui, &files);
        soak_navigate_to(&mut ui, album, "foto_00.png");
        let album_json = serde_json::json!(album.display().to_string());
        ui.until("soak album listed", move |f| {
            f["current_dir"] == album_json
                && f["loading"] == false
                && label(f, "foto_00.png")
                && label(f, "foto_07.png")
        });
        for view_command in ["Vista: Iconos grandes", "Vista: Iconos gigantes"] {
            soak_palette_command(&mut ui, view_command);
            ui.until("soak thumbnails requested", |f| {
                label(f, "foto_00.png") && label(f, "foto_07.png")
            });
            thread::sleep(Duration::from_millis(220));
            ui.frame();
        }
        // Vuelve a Detalles antes de cerrar para que la pestaña inicial no
        // dispare la miniatura Shell de video.mp4 en Iconos grandes/gigantes.
        soak_palette_command(&mut ui, "Vista: Detalles");
        let album_title = album
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        soak_close_active_tab(&mut ui, &album_title, &files);
    }

    soak_palette_command(&mut ui, "Vista: Detalles");
    soak_wait_loaded(&mut ui, &files, "notas.txt");

    let cycle_files = ["notas.txt", "main.rs", "lote-a.txt", "lote-b.txt", "foto.png"];
    for file_name in cycle_files {
        let frame = ui.frame();
        ui.click(&frame, file_name, 3);
        let expected_selection = serde_json::json!([file_name]);
        ui.until("soak cycle file selected", |f| {
            f["selected_names"] == expected_selection
        });
        ui.key(67, true); // Ctrl+C (portapapeles OLE)
        thread::sleep(Duration::from_millis(200));
        ui.frame();

        ui.key(75, true); // Ctrl+K
        ui.until("soak cycle palette open", |f| {
            f["palette"]["focus"] == true
        });
        ui.key(27, false);
        ui.until("soak cycle palette closed", |f| f["palette"].is_null());

        let frame = ui.frame();
        ui.click(&frame, file_name, 4);
        ui.until("soak cycle context menu open", |f| {
            label(f, "Propiedades")
        });
        ui.key(27, false);
        ui.until("soak cycle context menu closed", |f| {
            !label(f, "Propiedades")
        });
    }

    soak_palette_command(&mut ui, "Vista: Detalles");
    soak_wait_loaded(&mut ui, &files, "notas.txt");
    thread::sleep(Duration::from_millis(1500));

    let idle_started = Instant::now();
    let cpu_before = process.cpu_time_100ns();
    thread::sleep(Duration::from_secs(3));
    let cpu_after = process.cpu_time_100ns();
    let idle_cpu_pct = ((cpu_after.saturating_sub(cpu_before) as f64 / 10_000_000.0)
        / idle_started.elapsed().as_secs_f64())
        * 100.0;

    let (after_gdi, after_user) = process.gui_objects();
    let after_handles = process.handle_count();
    let after_threads = count_process_threads(process.pid);
    let (_, after_private_mb) = process.memory_mb();

    let gdi_delta = i64::from(after_gdi) - i64::from(baseline_gdi);
    let user_delta = i64::from(after_user) - i64::from(baseline_user);
    let handles_delta = i64::from(after_handles) - i64::from(baseline_handles);
    let threads_delta = after_threads as i64 - baseline_threads as i64;
    let private_delta = after_private_mb - baseline_private_mb;

    println!("=== YEX SOAK TEST: 25 PESTAÑAS Y FUGAS ===");
    println!(
        "{:<22} {:>12} {:>12} {:>12}",
        "Métrica", "Baseline", "After", "Delta"
    );
    println!("{}", "-".repeat(62));
    println!(
        "{:<22} {:>12} {:>12} {:+12}",
        "GDI Objects", baseline_gdi, after_gdi, gdi_delta
    );
    println!(
        "{:<22} {:>12} {:>12} {:+12}",
        "USER Objects", baseline_user, after_user, user_delta
    );
    println!(
        "{:<22} {:>12} {:>12} {:+12}",
        "Handles", baseline_handles, after_handles, handles_delta
    );
    println!(
        "{:<22} {:>12} {:>12} {:+12}",
        "Threads", baseline_threads, after_threads, threads_delta
    );
    println!(
        "{:<22} {:>12.2} {:>12.2} {:+12.2}",
        "PrivateUsage (MiB)",
        baseline_private_mb,
        after_private_mb,
        private_delta
    );
    println!(
        "{:<22} {:>12} {:>12} {:>12}",
        "Idle CPU (3s)",
        "n/a",
        format!("{idle_cpu_pct:.3}%"),
        "objetivo <0.1%"
    );
    println!(
        "Ciclos: 25 pestañas abiertas/cerradas, 5 ciclos de selección+Ctrl+C, paleta y menú contextual."
    );

    assert!(
        idle_cpu_pct < 0.1,
        "soak idle CPU too high: {idle_cpu_pct:.3}%"
    );
    assert!(
        gdi_delta <= 25,
        "GDI Objects leak after 25 tabs: delta {gdi_delta}"
    );
    assert!(
        user_delta <= 25,
        "USER Objects leak after 25 tabs: delta {user_delta}"
    );
    assert!(
        handles_delta <= 80,
        "handle leak after 25 tabs: delta {handles_delta}"
    );
    assert!(
        threads_delta <= 6,
        "thread leak after 25 tabs: delta {threads_delta}"
    );
    assert!(
        after_private_mb < 350.0,
        "PrivateUsage too high after soak: {after_private_mb:.2} MiB"
    );
    assert!(
        private_delta <= 75.0,
        "PrivateUsage grew too much after soak: {private_delta:+.2} MiB"
    );

    // SAFETY: `window` es el HWND vivo de yex en el escritorio oculto y `WM_CLOSE`
    // no transporta punteros en wparam/lparam.
    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    // SAFETY: `process.handle` es un handle de proceso válido mantenido vivo por
    // `LaunchedProcess` hasta después de esta espera.
    let wait_result = unsafe { WaitForSingleObject(process.handle, 5000) };
    assert_eq!(wait_result, 0, "soak graceful exit");
    let mut exit_code = 1;
    // SAFETY: `process.handle` es un handle de proceso vivo y `exit_code` es un
    // `u32` escribible en la pila.
    let got_exit_code = unsafe { GetExitCodeProcess(process.handle, &mut exit_code) };
    assert_ne!(got_exit_code, 0);
    assert_eq!(exit_code, 0, "soak yex exit code");
    drop(process);
    drop(desktop_thread);
    drop(desktop);
    drop(sandbox);
    assert!(!std::env::temp_dir().join("yex_qa_sandbox").exists());
    println!("Soak test completed cleanly.");
}
