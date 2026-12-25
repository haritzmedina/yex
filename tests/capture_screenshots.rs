//! Captura las capturas de pantalla limpias de la documentación sobre un
//! escritorio oculto de Windows con un proyecto y unidades sintéticas.
//!
//! Requiere un binario release con la feature `hidden-qa`:
//! `cargo build --release --features hidden-qa`
//! y se ejecuta con:
//! `cargo test --test capture_screenshots -- --ignored --nocapture`

#![cfg(windows)]
#![allow(clippy::undocumented_unsafe_blocks)]

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClientRect, GetWindowLongW, GetWindowRect, PostMessageW, SMTO_ABORTIFHUNG,
    SWP_NOACTIVATE, SWP_NOZORDER, SendMessageTimeoutW, SetWindowPos, WM_CLOSE, WM_NULL,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_THICKFRAME,
};

type Handle = *mut core::ffi::c_void;
type Hwnd = *mut core::ffi::c_void;
type Hdesk = *mut core::ffi::c_void;
type Bool = i32;

const DESKTOP_CREATEWINDOW: u32 = 0x0002;
const DESKTOP_ENUMERATE: u32 = 0x0040;
const DESKTOP_WRITEOBJECTS: u32 = 0x0080;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const GENERIC_ALL_DESKTOP: u32 =
    DESKTOP_CREATEWINDOW | DESKTOP_ENUMERATE | DESKTOP_WRITEOBJECTS | DESKTOP_READOBJECTS;

const QA_MSG: u32 = 0x8000 + 0x79;

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: Handle,
    h_std_output: Handle,
    h_std_error: Handle,
}

#[repr(C)]
struct ProcessInformation {
    h_process: Handle,
    h_thread: Handle,
    dw_process_id: u32,
    dw_thread_id: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateDesktopW(
        lpsz_desktop: *const u16,
        lpsz_device: *const u16,
        p_devmode: *mut core::ffi::c_void,
        dw_flags: u32,
        dw_desired_access: u32,
        lpsa: *mut core::ffi::c_void,
    ) -> Hdesk;
    fn CloseDesktop(h_desktop: Hdesk) -> Bool;
    fn EnumDesktopWindows(
        h_desktop: Hdesk,
        lpfn: unsafe extern "system" fn(Hwnd, isize) -> Bool,
        lparam: isize,
    ) -> Bool;
    fn GetWindowThreadProcessId(hwnd: Hwnd, lpdw_process_id: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: Hwnd) -> Bool;
    fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
    fn GetThreadDesktop(thread: u32) -> Hdesk;
    fn SetThreadDesktop(desktop: Hdesk) -> Bool;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateProcessW(
        lp_application_name: *const u16,
        lp_command_line: *mut u16,
        lp_process_attributes: *mut core::ffi::c_void,
        lp_thread_attributes: *mut core::ffi::c_void,
        b_inherit_handles: Bool,
        dw_creation_flags: u32,
        lp_environment: *mut core::ffi::c_void,
        lp_current_directory: *const u16,
        lp_startup_info: *const StartupInfoW,
        lp_process_information: *mut ProcessInformation,
    ) -> Bool;
    fn TerminateProcess(h_process: Handle, u_exit_code: u32) -> Bool;
    fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
    fn GetExitCodeProcess(h_process: Handle, lp_exit_code: *mut u32) -> Bool;
    fn CloseHandle(h_object: Handle) -> Bool;
    fn GetCurrentThreadId() -> u32;
}

fn wide_null(value: impl AsRef<OsStr>) -> Vec<u16> {
    value
        .as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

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

struct EnumState<'a> {
    target_pid: u32,
    title: &'a str,
    window: Hwnd,
}

unsafe extern "system" fn enum_desktop_proc(hwnd: Hwnd, lparam: isize) -> Bool {
    let state = unsafe { &mut *(lparam as *mut EnumState) };
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == state.target_pid && unsafe { IsWindowVisible(hwnd) } != 0 {
        let mut title = [0u16; 128];
        let length = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
        if String::from_utf16_lossy(&title[..length.max(0) as usize]).contains(state.title) {
            state.window = hwnd;
            return 0;
        }
    }
    1
}

struct HiddenDesktop {
    name_wide: Vec<u16>,
    handle: Hdesk,
}

impl HiddenDesktop {
    fn create(name: &str) -> Self {
        let name_wide = wide_null(name);
        let handle = unsafe {
            CreateDesktopW(
                name_wide.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                0,
                GENERIC_ALL_DESKTOP,
                ptr::null_mut(),
            )
        };
        assert!(
            !handle.is_null(),
            "CreateDesktopW failed for «{name}»: {}",
            std::io::Error::last_os_error()
        );
        Self {
            name_wide: wide_null(format!(r"winsta0\{name}")),
            handle,
        }
    }

    fn visible_window(&self, pid: u32) -> Option<Hwnd> {
        let mut state = EnumState {
            target_pid: pid,
            title: "yex",
            window: ptr::null_mut(),
        };
        unsafe {
            EnumDesktopWindows(
                self.handle,
                enum_desktop_proc,
                (&mut state as *mut EnumState) as isize,
            );
        }
        (!state.window.is_null()).then_some(state.window)
    }
}

impl Drop for HiddenDesktop {
    fn drop(&mut self) {
        unsafe {
            CloseDesktop(self.handle);
        }
    }
}

struct LaunchedProcess {
    handle: Handle,
    thread_handle: Handle,
    pid: u32,
}

impl LaunchedProcess {
    fn spawn_with_args(exe: &Path, args: &[&OsStr], desktop: &mut HiddenDesktop) -> Self {
        let mut cmd = OsString::new();
        for arg in std::iter::once(exe.as_os_str()).chain(args.iter().copied()) {
            if !cmd.is_empty() {
                cmd.push(" ");
            }
            cmd.push("\"");
            cmd.push(arg);
            cmd.push("\"");
        }
        let mut cmd_wide = wide_null(cmd);
        let exe_wide = wide_null(exe);
        let si = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as u32,
            lp_reserved: ptr::null_mut(),
            lp_desktop: desktop.name_wide.as_mut_ptr(),
            lp_title: ptr::null_mut(),
            dw_x: 0,
            dw_y: 0,
            dw_x_size: 0,
            dw_y_size: 0,
            dw_x_count_chars: 0,
            dw_y_count_chars: 0,
            dw_fill_attribute: 0,
            dw_flags: 0,
            w_show_window: 0,
            cb_reserved2: 0,
            lp_reserved2: ptr::null_mut(),
            h_std_input: ptr::null_mut(),
            h_std_output: ptr::null_mut(),
            h_std_error: ptr::null_mut(),
        };
        let mut pi = ProcessInformation {
            h_process: ptr::null_mut(),
            h_thread: ptr::null_mut(),
            dw_process_id: 0,
            dw_thread_id: 0,
        };
        let ok = unsafe {
            CreateProcessW(
                exe_wide.as_ptr(),
                cmd_wide.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                0,
                ptr::null_mut(),
                ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert!(
            ok != 0,
            "CreateProcessW failed for {}: {}",
            exe.display(),
            std::io::Error::last_os_error()
        );
        Self {
            handle: pi.h_process,
            thread_handle: pi.h_thread,
            pid: pi.dw_process_id,
        }
    }
}

impl Drop for LaunchedProcess {
    fn drop(&mut self) {
        unsafe {
            TerminateProcess(self.handle, 0);
            WaitForSingleObject(self.handle, 5_000);
            CloseHandle(self.thread_handle);
            CloseHandle(self.handle);
        }
    }
}

fn release_exe_path() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let exe = manifest_dir.join("target").join("release").join("yex.exe");
    assert!(
        exe.is_file(),
        "missing {}; build first with `cargo build --release --features hidden-qa`",
        exe.display()
    );
    exe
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
    let mut colors = HashSet::new();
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

    fn text(&self, text: &str) {
        for ch in text.chars() {
            self.post(2, ch as isize);
        }
    }

    fn move_pointer(&self, x: f32, y: f32) {
        let position = ((y.round() as isize) << 16) | x.round() as isize;
        self.post(6, position);
    }

    fn wheel(&self, delta_y: isize) {
        self.post(8, delta_y);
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

    fn park(&mut self) -> Value {
        self.move_pointer(10.0, 10.0);
        self.frame()
    }

    fn capture(&mut self, path: &Path) {
        self.revision += 1;
        let output = self.root.join(format!("egui-{}.png", self.revision));
        self.post(7, self.revision);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(png) = image::open(&output) {
                let png = png.into_rgb8();
                if has_content(png.as_raw(), png.width() as usize, png.height() as usize) {
                    fs::copy(&output, path).unwrap();
                    return;
                }
            }
            self.frame();
            thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "no usable PNG for {} (output exists={})",
            path.display(),
            output.exists()
        );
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
        let deadline = Instant::now() + Duration::from_secs(6);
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

fn all_labels(frame: &Value) -> Vec<String> {
    frame["labels"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry[0].as_str().map(str::to_owned))
        .collect()
}

fn has_sha256_label(frame: &Value) -> bool {
    all_labels(frame).iter().any(|text| {
        text.len() == 64 && text.chars().all(|ch| ch.is_ascii_hexdigit())
    })
}

fn selected_names(frame: &Value) -> Vec<String> {
    frame["selected_names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect()
}

fn assert_frame_clean(frame: &Value, forbidden: &[String]) {
    for text in all_labels(frame) {
        let lower = text.to_ascii_lowercase();
        for bad in forbidden {
            if bad.len() >= 3 {
                assert!(
                    !lower.contains(&bad.to_ascii_lowercase()),
                    "private path/value «{bad}» leaked in UI label «{text}»"
                );
            }
        }
        for real_mount in [r"E:\", r"F:\", r"Y:\", r"Z:\"] {
            assert!(
                !text.to_ascii_uppercase().contains(real_mount),
                "real drive «{real_mount}» leaked in UI label «{text}»"
            );
        }
    }
}

fn capture_clean(
    ui: &mut UiDriver,
    frame: Value,
    path: &Path,
    forbidden: &[String],
) {
    assert_frame_clean(&frame, forbidden);
    let frame = {
        ui.move_pointer(10.0, 10.0);
        ui.frame()
    };
    assert_frame_clean(&frame, forbidden);
    ui.capture(path);
    let size = fs::metadata(path)
        .unwrap_or_else(|err| panic!("missing screenshot {}: {err}", path.display()))
        .len();
    assert!(
        size > 10 * 1024,
        "screenshot {} is too small: {size} bytes",
        path.display()
    );
    let image = image::open(path).unwrap_or_else(|err| panic!("invalid PNG {}: {err}", path.display()));
    assert_eq!(
        (image.width(), image.height()),
        (1600, 900),
        "unexpected screenshot dimensions for {}",
        path.display()
    );
    println!(
        "Captured {} ({}×{}, {} bytes)",
        path.display(),
        image.width(),
        image.height(),
        size
    );
}

fn open_palette(ui: &mut UiDriver) -> Value {
    ui.park();
    ui.key(75, true);
    ui.until("palette focus", |frame| frame["palette"]["focus"] == true)
}

fn close_palette(ui: &mut UiDriver) {
    ui.key(27, false);
    ui.until("palette closed", |frame| frame["palette"].is_null());
}

fn palette_command(ui: &mut UiDriver, command: &str) {
    open_palette(ui);
    ui.text(command);
    ui.until("palette query match", |frame| {
        frame["palette"]["query"] == command
            && frame["palette"]["count"].as_u64().unwrap_or(0) > 0
    });
    ui.key(13, false);
    ui.until("palette command executed", |frame| frame["palette"].is_null());
}

fn gib(value: f32) -> u64 {
    (f64::from(value) * 1024.0 * 1024.0 * 1024.0) as u64
}

fn clamp_byte(value: f32) -> u8 {
    value.clamp(0.0, 255.0).round() as u8
}

fn blend(dst: &mut [f32; 3], src: [f32; 3], alpha: f32) {
    let alpha = alpha.clamp(0.0, 1.0);
    for channel in 0..3 {
        dst[channel] = dst[channel] * (1.0 - alpha) + src[channel] * alpha;
    }
}

struct Circle {
    center_x: f32,
    center_y: f32,
    radius: f32,
    fill: [f32; 3],
    alpha: f32,
}

fn circle(color: &mut [f32; 3], fx: f32, fy: f32, aspect: f32, circle: Circle) {
    let dx = (fx - circle.center_x) * aspect;
    let dy = fy - circle.center_y;
    let distance = (dx * dx + dy * dy).sqrt();
    let edge = (circle.radius - distance).clamp(0.0, 1.0) / 0.015;
    if edge > 0.0 {
        blend(color, circle.fill, circle.alpha * edge.min(1.0));
    }
}

fn save_art(path: &Path, width: u32, height: u32, style: u8) {
    let mut image = image::RgbImage::new(width, height);
    let aspect = width as f32 / height as f32;
    for y in 0..height {
        for x in 0..width {
            let fx = x as f32 / (width - 1) as f32;
            let fy = y as f32 / (height - 1) as f32;
            let mut color = match style {
                0 => {
                    let top = [34.0, 45.0, 112.0];
                    let bottom = [198.0, 71.0, 139.0];
                    let mix = (fx * 0.45 + fy * 0.55).clamp(0.0, 1.0);
                    [
                        top[0] + (bottom[0] - top[0]) * mix,
                        top[1] + (bottom[1] - top[1]) * mix,
                        top[2] + (bottom[2] - top[2]) * mix,
                    ]
                }
                1 => {
                    let left = [55.0, 35.0, 129.0];
                    let middle = [204.0, 65.0, 104.0];
                    let right = [252.0, 173.0, 69.0];
                    if fx < 0.55 {
                        let t = fx / 0.55;
                        [
                            left[0] + (middle[0] - left[0]) * t,
                            left[1] + (middle[1] - left[1]) * t,
                            left[2] + (middle[2] - left[2]) * t,
                        ]
                    } else {
                        let t = (fx - 0.55) / 0.45;
                        [
                            middle[0] + (right[0] - middle[0]) * t,
                            middle[1] + (right[1] - middle[1]) * t,
                            middle[2] + (right[2] - middle[2]) * t,
                        ]
                    }
                }
                _ => {
                    let top = [16.0, 121.0, 132.0];
                    let bottom = [39.0, 75.0, 183.0];
                    let mix = (fx * 0.35 + fy * 0.65).clamp(0.0, 1.0);
                    [
                        top[0] + (bottom[0] - top[0]) * mix,
                        top[1] + (bottom[1] - top[1]) * mix,
                        top[2] + (bottom[2] - top[2]) * mix,
                    ]
                }
            };

            match style {
                0 => {
                    let band = (fx * 0.7 + fy * 0.3).fract();
                    if (0.52..0.58).contains(&band) {
                        blend(&mut color, [255.0, 236.0, 197.0], 0.22);
                    }
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.72,
                            center_y: 0.34,
                            radius: 0.21,
                            fill: [255.0, 205.0, 112.0],
                            alpha: 0.92,
                        },
                    );
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.72,
                            center_y: 0.34,
                            radius: 0.29,
                            fill: [255.0, 236.0, 197.0],
                            alpha: 0.18,
                        },
                    );
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.22,
                            center_y: 0.76,
                            radius: 0.17,
                            fill: [93.0, 214.0, 255.0],
                            alpha: 0.35,
                        },
                    );
                }
                1 => {
                    for index in 0..5 {
                        let offset = index as f32 * 0.22;
                        let band = (fx * 0.8 - fy * 0.45 + offset).fract();
                        if (0.46..0.52).contains(&band) {
                            blend(&mut color, [255.0, 240.0, 210.0], 0.18);
                        }
                    }
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.76,
                            center_y: 0.36,
                            radius: 0.16,
                            fill: [255.0, 238.0, 170.0],
                            alpha: 0.9,
                        },
                    );
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.30,
                            center_y: 0.42,
                            radius: 0.23,
                            fill: [104.0, 72.0, 220.0],
                            alpha: 0.3,
                        },
                    );
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.56,
                            center_y: 0.76,
                            radius: 0.18,
                            fill: [255.0, 129.0, 132.0],
                            alpha: 0.35,
                        },
                    );
                }
                _ => {
                    let band = (fx * 2.2 - fy * 0.6).fract();
                    if band < 0.08 {
                        blend(&mut color, [173.0, 255.0, 236.0], 0.22);
                    }
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.26,
                            center_y: 0.34,
                            radius: 0.19,
                            fill: [131.0, 248.0, 210.0],
                            alpha: 0.55,
                        },
                    );
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.72,
                            center_y: 0.63,
                            radius: 0.24,
                            fill: [82.0, 176.0, 255.0],
                            alpha: 0.45,
                        },
                    );
                    circle(
                        &mut color,
                        fx,
                        fy,
                        aspect,
                        Circle {
                            center_x: 0.72,
                            center_y: 0.63,
                            radius: 0.11,
                            fill: [238.0, 250.0, 255.0],
                            alpha: 0.35,
                        },
                    );
                }
            }

            image.put_pixel(
                x,
                y,
                image::Rgb([
                    clamp_byte(color[0]),
                    clamp_byte(color[1]),
                    clamp_byte(color[2]),
                ]),
            );
        }
    }
    image
        .save(path)
        .unwrap_or_else(|err| panic!("failed to write {}: {err}", path.display()));
}

fn write_minimal_pdf(path: &Path) {
    let stream = "BT\n/F1 28 Tf\n72 760 Td\n(Acme Studio - Budget 2026) Tj\nET\n\
                  BT\n/F1 14 Tf\n72 720 Td\n(Planning, headcount and infrastructure forecast.) Tj\nET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    fs::write(path, out).unwrap();
}

const CONFIG_TOML: &str = r#"language = "en"
theme = "dark"
view_mode = "details"
auto_check_updates = false
restore_session = false
hide_known_extensions = false
persist_recent = false
folders_first = true
show_hidden = false
show_system = false

[columns]
size = true
modified = true
created = false
kind = true

[integrations]
terminal = true
use_windows_terminal = false

[integrations.seven_zip]
enabled = true
path = 'C:\Program Files\7-Zip\7zFM.exe'

[integrations.notepad_plus_plus]
enabled = true
path = 'C:\Program Files\Notepad++\notepad++.exe'

[integrations.vlc]
enabled = true
path = 'C:\Program Files\VideoLAN\VLC\vlc.exe'

[integrations.windows_defender]
enabled = true
path = 'C:\Program Files\Windows Defender\MpCmdRun.exe'

[integrations.vscode]
enabled = true
path = 'C:\Program Files\Microsoft VS Code\Code.exe'

[[custom_integrations]]
name = "OpenCode"
group = "Open with AI"
kind = "terminal"
command = "opencode"
args = []
target = "both"
allow_multiple = false
extensions = ["md", "txt", "rs", "toml", "json"]
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Claude Code"
group = "Open with AI"
kind = "terminal"
command = "claude"
args = []
target = "both"
allow_multiple = false
extensions = ["md", "txt", "rs", "toml", "json"]
show_in_context_menu = true
show_in_palette = true

[[custom_integrations]]
name = "Git Bash"
group = "Shells"
kind = "executable"
command = 'C:\Program Files\Git\bin\bash.exe'
args = ["--cd", "{dir}"]
target = "folder_or_background"
allow_multiple = false
extensions = []
show_in_context_menu = true
show_in_palette = true
"#;

struct Sandbox {
    workspace: PathBuf,
    qa_root: PathBuf,
    project: PathBuf,
}

impl Sandbox {
    fn create() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let workspace = std::env::temp_dir().join(format!(
            "yex_clean_screenshots_{}_{}",
            std::process::id(),
            stamp
        ));
        let _ = fs::remove_dir_all(&workspace);
        let qa_root = workspace.join("qa");
        let project = workspace.join("acme-studio");
        fs::create_dir_all(&qa_root).unwrap();
        fs::create_dir_all(&project).unwrap();

        for folder in ["assets", "docs", "releases", "src", "tests"] {
            fs::create_dir(project.join(folder)).unwrap();
        }

        fs::write(
            project.join("README.md"),
            "# Acme Studio\n\n\
             A calm, focused workspace for design, engineering and release planning.\n\n\
             ## Highlights\n\n\
             - Fast project navigation and search\n\
             - Image, text and PDF previews\n\
             - Bulk rename with live preview\n\
             - Built-in integrations for editors and terminals\n\n\
             ## Getting started\n\n\
             1. Open `src/` to explore the sample code.\n\
             2. Review `docs/` for architecture notes.\n\
             3. Check `releases/` before publishing.\n",
        )
        .unwrap();
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname = \"acme-studio\"\nversion = \"0.4.0\"\nedition = \"2024\"\n\n\
             [dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\n",
        )
        .unwrap();
        fs::write(
            project.join("notes.txt"),
            "Release checklist\n\
             - Review the 2026 budget\n\
             - Refresh hero artwork\n\
             - Confirm invoices with accounting\n\
             - Tag v0.4.0 after smoke tests\n",
        )
        .unwrap();
        for (name, client, amount) in [
            ("invoice-01.txt", "Northwind Traders", "2,400.00"),
            ("invoice-02.txt", "Contoso Design", "1,850.00"),
            ("invoice-03.txt", "Fabrikam Labs", "3,120.00"),
        ] {
            fs::write(
                project.join(name),
                format!(
                    "ACME STUDIO\nInvoice {name}\nClient: {client}\nAmount due: EUR {amount}\nStatus: Paid\n"
                ),
            )
            .unwrap();
        }
        fs::write(
            project.join("assets/brand-notes.txt"),
            "Palette: deep navy, warm coral, aqua accents.\n",
        )
        .unwrap();
        fs::write(
            project.join("docs/architecture.md"),
            "# Architecture\n\nThe studio workspace keeps UI state separate from file operations.\n",
        )
        .unwrap();
        fs::write(
            project.join("releases/v0.4.0.md"),
            "# v0.4.0\n\n- New visual identity\n- Faster project search\n",
        )
        .unwrap();
        fs::write(
            project.join("src/lib.rs"),
            "pub fn studio_name() -> &'static str {\n    \"Acme Studio\"\n}\n",
        )
        .unwrap();
        fs::write(
            project.join("tests/smoke.rs"),
            "#[test]\nfn smoke() {\n    assert_eq!(acme_studio::studio_name(), \"Acme Studio\");\n}\n",
        )
        .unwrap();

        write_minimal_pdf(&project.join("budget-2026.pdf"));
        save_art(&project.join("cover.png"), 800, 450, 0);
        save_art(&project.join("hero-banner.png"), 960, 400, 1);
        save_art(&project.join("teaser.jpg"), 800, 450, 2);

        fs::write(qa_root.join("config.toml"), CONFIG_TOML).unwrap();
        let demo = json!({
            "drives": [
                {
                    "path": "C:\\",
                    "label": "System",
                    "total_space": gib(512.0),
                    "available_space": gib(184.2),
                    "remote": false
                },
                {
                    "path": "D:\\",
                    "label": "Projects",
                    "total_space": gib(1000.0),
                    "available_space": gib(420.5),
                    "remote": false
                }
            ],
            "path_alias": {
                "from": project.to_string_lossy(),
                "to": r"D:\Projects\acme-studio"
            }
        });
        fs::write(
            qa_root.join("demo.json"),
            serde_json::to_vec_pretty(&demo).unwrap(),
        )
        .unwrap();

        Self {
            workspace,
            qa_root,
            project,
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.workspace) {
            eprintln!("screenshot QA cleanup {}: {error}", self.workspace.display());
        }
    }
}

#[test]
#[ignore = "requires a hidden Windows desktop and target/release/yex.exe built with --features hidden-qa"]
fn capture_documentation_screenshots() {
    let sandbox = Sandbox::create();
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let shots_dir = repo_root.join("docs").join("screenshots");
    fs::create_dir_all(&shots_dir).unwrap();

    let mut forbidden = vec![
        sandbox.workspace.to_string_lossy().into_owned(),
        sandbox.qa_root.to_string_lossy().into_owned(),
        sandbox.project.to_string_lossy().into_owned(),
    ];
    for variable in ["USERPROFILE", "HOME"] {
        if let Some(value) = std::env::var_os(variable)
            && !value.is_empty()
        {
            forbidden.push(PathBuf::from(value).to_string_lossy().into_owned());
        }
    }
    for variable in ["USERNAME", "USER"] {
        if let Some(value) = std::env::var_os(variable) {
            let name = value.to_string_lossy().trim().to_owned();
            if name.len() >= 4 {
                forbidden.push(name);
            }
        }
    }
    if let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() {
        for disk in disks.iter() {
            let label = disk.name().to_string_lossy().trim().to_owned();
            if !label.is_empty() && label != "System" && label != "Projects" {
                forbidden.push(label);
            }
        }
    }

    let exe = std::env::var_os("YEX_QA_EXE").map_or_else(release_exe_path, PathBuf::from);
    let mut desktop = HiddenDesktop::create("yex_qa_hidden");
    let process = LaunchedProcess::spawn_with_args(
        &exe,
        &[
            OsStr::new("--qa-hidden"),
            sandbox.qa_root.as_os_str(),
            sandbox.project.as_os_str(),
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
    let style = unsafe { GetWindowLongW(window, GWL_STYLE) } as u32;
    let required = WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX;
    assert_eq!(style & required, required);
    let mut outer_w = 1600;
    let mut outer_h = 900;
    for _ in 0..2 {
        assert_ne!(
            unsafe {
                SetWindowPos(
                    window,
                    ptr::null_mut(),
                    0,
                    0,
                    outer_w,
                    outer_h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            },
            0
        );
        thread::sleep(Duration::from_millis(150));
        let bounds = window_rect(window);
        let mut client = RECT::default();
        assert_ne!(unsafe { GetClientRect(window, &mut client) }, 0);
        let extra_w = (bounds.right - bounds.left) - (client.right - client.left);
        let extra_h = (bounds.bottom - bounds.top) - (client.bottom - client.top);
        outer_w = 1600 + extra_w;
        outer_h = 900 + extra_h;
    }
    thread::sleep(Duration::from_millis(200));
    let bounds = window_rect(window);
    let mut client = RECT::default();
    assert_ne!(unsafe { GetClientRect(window, &mut client) }, 0);
    println!(
        "Window outer {}x{} client {}x{}",
        bounds.right - bounds.left,
        bounds.bottom - bounds.top,
        client.right - client.left,
        client.bottom - client.top
    );
    assert_eq!(client.right - client.left, 1600, "client width");
    assert_eq!(client.bottom - client.top, 900, "client height");
    send(window, WM_NULL, 0);

    let mut ui = UiDriver {
        window,
        root: &sandbox.qa_root,
        revision: 0,
    };
    let frame = ui.until("initial demo project loaded", |frame| {
        !frame["loading"].as_bool().unwrap_or(true)
            && frame["entries_count"] == 15
            && label(frame, "assets")
            && label(frame, "budget-2026.pdf")
    });
    assert_frame_clean(&frame, &forbidden);
    assert!(label(&frame, "System (C:)"));
    assert!(label(&frame, "Projects (D:)"));
    assert!(label(&frame, "D:"));
    assert!(label(&frame, "Projects"));
    assert!(label(&frame, "acme-studio"));

    // 1. Dark Details view on the clean synthetic root.
    let frame = ui.park();
    capture_clean(
        &mut ui,
        frame,
        &shots_dir.join("yex-dark.png"),
        &forbidden,
    );

    // 2. Pixel-aligned Light Details view.
    palette_command(&mut ui, "Theme: Light");
    thread::sleep(Duration::from_millis(250));
    let frame = ui.until("light theme applied", |frame| {
        label(frame, "README.md") && label(frame, "Projects (D:)")
    });
    capture_clean(
        &mut ui,
        frame,
        &shots_dir.join("yex-light.png"),
        &forbidden,
    );
    palette_command(&mut ui, "Theme: Dark");
    thread::sleep(Duration::from_millis(200));
    ui.frame();

    // 3. Large icons view with generated image thumbnails.
    palette_command(&mut ui, "View: Large icons");
    thread::sleep(Duration::from_millis(1800));
    let frame = ui.frame();
    assert!(label(&frame, "cover.png") && label(&frame, "hero-banner.png"));
    let frame = ui.park();
    capture_clean(
        &mut ui,
        frame,
        &shots_dir.join("views-large-icons.png"),
        &forbidden,
    );
    palette_command(&mut ui, "View: Details");
    thread::sleep(Duration::from_millis(150));
    ui.frame();

    // 4. Settings -> Integrations with built-in rows and custom integrations.
    palette_command(&mut ui, "Settings: Integrations");
    let mut settings_frame = ui.until("settings integrations open", |frame| {
        label(frame, "Settings")
            && label(frame, "Integrations")
            && label(frame, "7-Zip")
            && label(frame, "Notepad++")
            && label(frame, "VLC")
    });
    ui.move_pointer(880.0, 450.0);
    ui.frame();
    let mut scrolled_to_custom = false;
    for _ in 0..160 {
        let has_custom = label(&settings_frame, "Custom integrations (from config.toml)")
            && label(&settings_frame, "OpenCode")
            && label(&settings_frame, "Claude Code")
            && label(&settings_frame, "Git Bash");
        let has_builtin = [
            "7-Zip",
            "Notepad++",
            "VLC",
            "Windows Defender",
            "Visual Studio Code",
            "Windows Terminal",
            "Set yex as default folder explorer",
        ]
        .iter()
        .any(|text| label(&settings_frame, text));
        if has_custom && has_builtin {
            scrolled_to_custom = true;
            break;
        }
        ui.wheel(-20);
        thread::sleep(Duration::from_millis(20));
        settings_frame = ui.frame();
    }
    assert!(
        scrolled_to_custom,
        "settings did not reveal both built-in and custom integrations: {:?}",
        all_labels(&settings_frame)
    );
    ui.move_pointer(10.0, 10.0);
    settings_frame = ui.frame();
    capture_clean(
        &mut ui,
        settings_frame,
        &shots_dir.join("settings-integrations.png"),
        &forbidden,
    );
    ui.key(27, false);
    ui.until("settings closed", |frame| {
        frame["palette"].is_null()
            && !label(frame, "Custom integrations (from config.toml)")
            && !label(frame, "Appearance")
    });

    // Reload configuration so the palette receives the custom integrations.
    palette_command(&mut ui, "Reload configuration (config.toml)");
    let frame = ui.until("configuration reloaded", |frame| {
        label(frame, "Configuration reloaded from config.toml.")
    });
    if label(&frame, "×") {
        ui.click(&frame, "×", 3);
        ui.until("reload notice dismissed", |frame| {
            !label(frame, "Configuration reloaded from config.toml.")
        });
    }
    thread::sleep(Duration::from_millis(500));
    ui.frame();

    // Select README.md to drive contextual actions and integrations.
    let frame = ui.frame();
    if selected_names(&frame) != ["README.md"] {
        ui.click(&frame, "README.md", 3);
    }
    let frame = ui.until("README selected", |frame| {
        selected_names(frame) == ["README.md"]
    });
    assert_frame_clean(&frame, &forbidden);

    // 5. Ctrl+K filtered by "open" (integrates commands and custom integrations).
    open_palette(&mut ui);
    ui.text("open");
    ui.until("palette filtered by open", |frame| {
        frame["palette"]["query"] == "open"
            && frame["palette"]["count"].as_u64().unwrap_or(0) >= 2
            && label(frame, "Open with AI — OpenCode")
            && label(frame, "Open with AI — Claude Code")
    });
    let filtered_frame = ui.park();
    capture_clean(
        &mut ui,
        filtered_frame,
        &shots_dir.join("ctrl-k-filter.png"),
        &forbidden,
    );
    close_palette(&mut ui);

    // 6. Ctrl+K palette scrolled to contextual actions and integrations.
    open_palette(&mut ui);
    let mut palette_frame = ui.frame();
    let mut found_actions = false;
    for _ in 0..40 {
        if label(&palette_frame, "Properties")
            && label(&palette_frame, "Compute SHA-256")
            && label(&palette_frame, "Open with AI — OpenCode")
            && label(&palette_frame, "Open with AI — Claude Code")
        {
            found_actions = true;
            break;
        }
        ui.key(40, false);
        thread::sleep(Duration::from_millis(30));
        palette_frame = ui.frame();
    }
    assert!(
        found_actions,
        "palette did not reach actions and integrations: {:?}",
        all_labels(&palette_frame)
    );
    palette_frame = ui.park();
    capture_clean(
        &mut ui,
        palette_frame,
        &shots_dir.join("ctrl-k-palette.png"),
        &forbidden,
    );
    close_palette(&mut ui);

    // 7. Properties with computed SHA-256 over README.md.
    open_palette(&mut ui);
    ui.text("Compute SHA-256");
    ui.until("SHA-256 command filtered", |frame| {
        frame["palette"]["query"] == "Compute SHA-256"
            && frame["palette"]["count"].as_u64().unwrap_or(0) > 0
    });
    ui.key(13, false);
    ui.until("properties opened", |frame| frame["palette"].is_null());
    ui.until("properties SHA-256 ready", |frame| {
        label(frame, "Properties")
            && label(frame, r"D:\Projects\acme-studio\README.md")
            && label(frame, "SHA-256")
            && !label(frame, "Calculating properties and size…")
            && !label(frame, "Computing SHA-256…")
            && has_sha256_label(frame)
    });
    let properties_frame = {
        ui.move_pointer(10.0, 10.0);
        let frame = ui.frame();
        assert!(
            has_sha256_label(&frame),
            "SHA-256 disappeared after parking pointer"
        );
        frame
    };
    capture_clean(
        &mut ui,
        properties_frame,
        &shots_dir.join("properties-sha256.png"),
        &forbidden,
    );
    ui.key(27, false);
    ui.until("properties closed", |frame| {
        !label(frame, "Exact size") && !label(frame, "SHA-256")
    });

    // 8. Bulk rename dialog with invoice-01..03 selected.
    let frame = ui.frame();
    ui.click(&frame, "invoice-01.txt", 3);
    let mut bulk_frame = ui.until("invoice-01 selected", |frame| {
        selected_names(frame) == ["invoice-01.txt"]
    });
    ui.click(&bulk_frame, "invoice-02.txt", 5);
    bulk_frame = ui.until("invoice-02 selected", |frame| {
        let names = selected_names(frame);
        names.len() == 2 && names.contains(&"invoice-01.txt".to_owned()) && names.contains(&"invoice-02.txt".to_owned())
    });
    ui.click(&bulk_frame, "invoice-03.txt", 5);
    bulk_frame = ui.until("invoices 01-03 selected", |frame| {
        let names = selected_names(frame);
        names.len() == 3
            && names.contains(&"invoice-01.txt".to_owned())
            && names.contains(&"invoice-02.txt".to_owned())
            && names.contains(&"invoice-03.txt".to_owned())
    });
    assert_frame_clean(&bulk_frame, &forbidden);
    ui.key(113, false);
    ui.until("bulk rename opened", |frame| {
        frame["bulk"] == true
            && label(frame, "Bulk rename")
            && label(frame, "(3 items)")
            && label(frame, "Base name")
    });
    ui.text("Invoice");
    ui.until("bulk rename preview updated", |frame| {
        label(frame, "Invoice (1).txt")
            && label(frame, "Invoice (2).txt")
            && label(frame, "Invoice (3).txt")
    });
    let bulk_frame = ui.park();
    capture_clean(
        &mut ui,
        bulk_frame,
        &shots_dir.join("bulk-rename.png"),
        &forbidden,
    );
    ui.key(27, false);
    ui.until("bulk rename closed", |frame| frame["bulk"] == false);

    assert_ne!(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) }, 0);
    assert_eq!(
        unsafe { WaitForSingleObject(process.handle, 5000) },
        0,
        "graceful close"
    );
    let mut exit_code = 1;
    assert_ne!(
        unsafe { GetExitCodeProcess(process.handle, &mut exit_code) },
        0
    );
    assert_eq!(exit_code, 0, "yex exit code");
    drop(process);
    drop(desktop_thread);
    drop(desktop);
    let workspace = sandbox.workspace.clone();
    drop(sandbox);
    assert!(!workspace.exists(), "sandbox workspace was not removed");

    for name in [
        "yex-dark.png",
        "yex-light.png",
        "views-large-icons.png",
        "ctrl-k-palette.png",
        "ctrl-k-filter.png",
        "bulk-rename.png",
        "properties-sha256.png",
        "settings-integrations.png",
    ] {
        let path = shots_dir.join(name);
        let size = fs::metadata(&path)
            .unwrap_or_else(|err| panic!("missing {}: {err}", path.display()))
            .len();
        assert!(size > 10 * 1024, "{} is too small: {size}", path.display());
        println!("Verified {} ({size} bytes)", path.display());
    }
    println!("All clean documentation screenshots captured.");
}
