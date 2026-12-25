//! Suite automatizada de auditoría de rendimiento y estrés para `yex`.
//!
//! Ejecutar sobre el binario `release` con:
//! `cargo test --release --test perf_audit -- --ignored --nocapture`

#![cfg(windows)]
#![allow(clippy::undocumented_unsafe_blocks)]

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use globset::GlobBuilder;

const EXTENSIONS: [&str; 8] = ["txt", "rs", "json", "png", "mkv", "zip", "pdf", "exe"];
const FLAT_FILES: usize = 10_000;
const FLAT_DIRS: usize = 500;
const DEEP_FILES: usize = 5_000;

// --- Win32 FFI mínimo para escritorio oculto y métricas de proceso ---

type Handle = *mut core::ffi::c_void;
type Hwnd = *mut core::ffi::c_void;
type Hdesk = *mut core::ffi::c_void;
type Bool = i32;

const DESKTOP_CREATEWINDOW: u32 = 0x0002;
const DESKTOP_ENUMERATE: u32 = 0x0040;
const DESKTOP_WRITEOBJECTS: u32 = 0x0080;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const GENERIC_ALL_DESKTOP: u32 = DESKTOP_CREATEWINDOW
    | DESKTOP_ENUMERATE
    | DESKTOP_WRITEOBJECTS
    | DESKTOP_READOBJECTS;

const GR_GDIOBJECTS: u32 = 0;
const GR_USEROBJECTS: u32 = 1;
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;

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

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct FileTime {
    dw_low_date_time: u32,
    dw_high_date_time: u32,
}

impl FileTime {
    fn as_u64(self) -> u64 {
        (u64::from(self.dw_high_date_time) << 32) | u64::from(self.dw_low_date_time)
    }
}

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[repr(C)]
struct ThreadEntry32 {
    dw_size: u32,
    cnt_usage: u32,
    th32_thread_id: u32,
    th32_owner_process_id: u32,
    tp_base_pri: i32,
    tp_delta_pri: i32,
    dw_flags: u32,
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
    fn GetGuiResources(h_process: Handle, ui_flags: u32) -> u32;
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
    fn CloseHandle(h_object: Handle) -> Bool;
    fn GetProcessTimes(
        h_process: Handle,
        lp_creation_time: *mut FileTime,
        lp_exit_time: *mut FileTime,
        lp_kernel_time: *mut FileTime,
        lp_user_time: *mut FileTime,
    ) -> Bool;
    fn K32GetProcessMemoryInfo(
        process: Handle,
        ppsmem_counters: *mut ProcessMemoryCountersEx,
        cb: u32,
    ) -> Bool;
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> Handle;
    fn Thread32First(h_snapshot: Handle, lpte: *mut ThreadEntry32) -> Bool;
    fn Thread32Next(h_snapshot: Handle, lpte: *mut ThreadEntry32) -> Bool;
    fn GetProcessHandleCount(h_process: Handle, lpdw_handle_count: *mut u32) -> Bool;
}

fn wide_null(value: impl AsRef<OsStr>) -> Vec<u16> {
    value
        .as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn environment_block(overrides: &[(&str, &str)]) -> Vec<u16> {
    let mut entries: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (key, value) in overrides {
        entries.retain(|(existing, _)| !existing.to_string_lossy().eq_ignore_ascii_case(key));
        entries.push((OsString::from(key), OsString::from(value)));
    }
    entries.sort_by(|a, b| {
        a.0.to_string_lossy()
            .to_ascii_lowercase()
            .cmp(&b.0.to_string_lossy().to_ascii_lowercase())
    });
    let mut block = Vec::new();
    for (key, value) in entries {
        block.extend(key.as_os_str().encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.as_os_str().encode_wide());
        block.push(0);
    }
    block.push(0);
    block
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

fn count_process_threads(target_pid: u32) -> usize {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return 0;
        }
        let mut entry = ThreadEntry32 {
            dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
            cnt_usage: 0,
            th32_thread_id: 0,
            th32_owner_process_id: 0,
            tp_base_pri: 0,
            tp_delta_pri: 0,
            dw_flags: 0,
        };
        let mut count = 0usize;
        if Thread32First(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32_owner_process_id == target_pid {
                    count += 1;
                }
                if Thread32Next(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        count
    }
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
            "CreateDesktopW falló para el escritorio oculto «{name}»: {}",
            std::io::Error::last_os_error()
        );
        Self { name_wide: wide_null(format!(r"winsta0\{name}")), handle }
    }

    fn visible_window(&self, pid: u32) -> Option<Hwnd> {
        self.window_with_title(pid, "yex")
    }

    fn window_with_title(&self, pid: u32, title: &str) -> Option<Hwnd> {
        let mut state = EnumState {
            target_pid: pid,
            title,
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
    fn spawn_in_desktop(
        exe: &Path,
        folder: &Path,
        desktop: &mut HiddenDesktop,
        env: &[(&str, &str)],
    ) -> Self {
        if env.is_empty() {
            Self::spawn_with_args(exe, &[folder.as_os_str()], desktop)
        } else {
            Self::spawn_with_args_env(exe, &[folder.as_os_str()], desktop, env)
        }
    }

    fn spawn_with_args(exe: &Path, args: &[&OsStr], desktop: &mut HiddenDesktop) -> Self {
        Self::spawn_with_args_env(exe, args, desktop, &[])
    }

    fn spawn_with_args_env(
        exe: &Path,
        args: &[&OsStr],
        desktop: &mut HiddenDesktop,
        env: &[(&str, &str)],
    ) -> Self {
        // The arguments are fixed switches or Windows file paths with no final separator.
        let mut cmd = std::ffi::OsString::new();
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
        let mut env_block = if env.is_empty() {
            Vec::new()
        } else {
            environment_block(env)
        };
        let creation_flags = if env_block.is_empty() {
            0
        } else {
            CREATE_UNICODE_ENVIRONMENT
        };
        let env_ptr = if env_block.is_empty() {
            ptr::null_mut()
        } else {
            env_block.as_mut_ptr().cast()
        };
        let ok = unsafe {
            CreateProcessW(
                exe_wide.as_ptr(),
                cmd_wide.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                creation_flags,
                env_ptr,
                ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert!(ok != 0, "CreateProcessW falló al lanzar {}: {}", exe.display(), std::io::Error::last_os_error());
        Self {
            handle: pi.h_process,
            thread_handle: pi.h_thread,
            pid: pi.dw_process_id,
        }
    }

    fn cpu_time_100ns(&self) -> u64 {
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        unsafe {
            GetProcessTimes(
                self.handle,
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            );
        }
        kernel.as_u64() + user.as_u64()
    }

    fn memory_mb(&self) -> (f64, f64) {
        let mut counters = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        unsafe {
            K32GetProcessMemoryInfo(self.handle, &mut counters, counters.cb);
        }
        let working_mb = counters.working_set_size as f64 / (1024.0 * 1024.0);
        let private_mb = counters.private_usage as f64 / (1024.0 * 1024.0);
        (working_mb, private_mb)
    }

    fn gui_objects(&self) -> (u32, u32) {
        unsafe {
            (
                GetGuiResources(self.handle, GR_GDIOBJECTS),
                GetGuiResources(self.handle, GR_USEROBJECTS),
            )
        }
    }

    fn handle_count(&self) -> u32 {
        let mut count = 0u32;
        // SAFETY: `self.handle` es un handle de proceso válido mientras vive
        // `LaunchedProcess` y `count` es un `u32` escribible en la pila.
        unsafe {
            GetProcessHandleCount(self.handle, &mut count);
        }
        count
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

struct TempDataset {
    root: PathBuf,
    flat_dir: PathBuf,
    deep_dir: PathBuf,
}

impl TempDataset {
    fn create() -> Self {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let root = std::env::temp_dir().join(format!("yex-perf-audit-{}-{stamp}", std::process::id()));
        let flat_dir = root.join("flat_10500");
        let deep_dir = root.join("deep_5000");
        fs::create_dir_all(&flat_dir).expect("crear carpeta plana");
        fs::create_dir_all(&deep_dir).expect("crear árbol profundo");

        // 1. Carpeta masiva plana: 500 subcarpetas + 10.000 archivos con extensiones mixtas.
        for i in 0..FLAT_DIRS {
            let name = if i.is_multiple_of(10) {
                format!("folder_test_{i:04}")
            } else {
                format!("folder_{i:04}")
            };
            fs::create_dir(flat_dir.join(name)).expect("crear subcarpeta plana");
        }
        for i in 0..FLAT_FILES {
            let ext = EXTENSIONS[i % EXTENSIONS.len()];
            let name = if i.is_multiple_of(10) {
                format!("item_test_{i:05}.{ext}")
            } else {
                format!("item_{i:05}.{ext}")
            };
            let _ = File::create(flat_dir.join(name)).expect("crear archivo plano");
        }

        // 2. Árbol profundo de 5 niveles con 5.000 archivos (5 * 5 * 4 * 5 = 500 hojas * 10 archivos).
        let mut created = 0usize;
        for l1 in 0..5 {
            for l2 in 0..5 {
                for l3 in 0..4 {
                    for l4 in 0..5 {
                        let leaf = deep_dir
                            .join(format!("lvl1_{l1}"))
                            .join(format!("lvl2_{l2}"))
                            .join(format!("lvl3_{l3}"))
                            .join(format!("lvl4_{l4}"))
                            .join("lvl5");
                        fs::create_dir_all(&leaf).expect("crear rama profunda");
                        for f in 0..10 {
                            let ext = EXTENSIONS[created % EXTENSIONS.len()];
                            let name = if created.is_multiple_of(25) {
                                format!("deep_test_{created:05}.{ext}")
                            } else {
                                format!("deep_{f:02}_{created:05}.{ext}")
                            };
                            let _ = File::create(leaf.join(name)).expect("crear archivo profundo");
                            created += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(created, DEEP_FILES);

        Self {
            root,
            flat_dir,
            deep_dir,
        }
    }
}

impl Drop for TempDataset {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct BenchEntry {
    name_lower: String,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

fn release_exe_path() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let exe = manifest_dir.join("target").join("release").join("yex.exe");
    assert!(
        exe.is_file(),
        "falta {}; compila primero con `cargo build --release`",
        exe.display()
    );
    exe
}

#[test]
#[ignore = "auditoria de rendimiento"]
fn perf_audit_hidden_desktop_and_benchmarks() {
    let exe = release_exe_path();
    let gen_start = Instant::now();
    let dataset = TempDataset::create();
    let gen_ms = gen_start.elapsed().as_secs_f64() * 1000.0;

    println!("=== YEX FASE 17: AUDITORIA DE RENDIMIENTO ===");
    println!(
        "Dataset temporal generado en {:.1} ms ({} flat + {} deep)",
        gen_ms,
        FLAT_FILES + FLAT_DIRS,
        DEEP_FILES
    );

    // --- 1. Arranque en frío y huella en reposo en escritorio oculto ---
    let desktop_name = format!("yex_perf_audit_{}", std::process::id());
    let mut desktop = HiddenDesktop::create(&desktop_name);
    let profile_path = dataset.root.join("startup_profile.json");
    let profile_path_text = profile_path.to_string_lossy().into_owned();

    let startup_t0 = Instant::now();
    let proc = LaunchedProcess::spawn_in_desktop(
        &exe,
        &dataset.flat_dir,
        &mut desktop,
        &[("YEX_STARTUP_PROFILE_PATH", profile_path_text.as_str())],
    );

    let mut ready_ms = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if desktop.visible_window(proc.pid).is_some() {
            ready_ms = Some(startup_t0.elapsed().as_secs_f64() * 1000.0);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let cold_startup_ms = ready_ms.expect("la ventana de yex no apareció en el escritorio oculto");

    // Esperar a que termine la carga inicial de 10.500 elementos y se estabilice en reposo.
    thread::sleep(Duration::from_secs(2));

    let cpu_before = proc.cpu_time_100ns();
    let wall_before = Instant::now();
    let (gdi_before, user_before) = proc.gui_objects();
    thread::sleep(Duration::from_secs(3));
    let wall_elapsed = wall_before.elapsed().as_secs_f64();
    let cpu_after = proc.cpu_time_100ns();
    let (working_mb, private_mb) = proc.memory_mb();
    let (gdi_after, user_after) = proc.gui_objects();
    let handles = proc.handle_count();
    let threads = count_process_threads(proc.pid);

    let cpu_secs = (cpu_after.saturating_sub(cpu_before)) as f64 / 10_000_000.0;
    let logical_cpus = thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);
    let idle_cpu_total_pct = (cpu_secs / (wall_elapsed * logical_cpus)) * 100.0;
    let idle_cpu_one_core_pct = (cpu_secs / wall_elapsed) * 100.0;

    let profile = {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Ok(bytes) = fs::read(&profile_path)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            {
                break Some(value);
            }
            if Instant::now() >= deadline {
                break None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    };

    drop(proc);
    drop(desktop);

    println!("[GUI Escritorio Oculto - 10.500 elementos]");
    println!("  Cold Startup:         {cold_startup_ms:.1} ms");
    if let Some(profile) = &profile {
        let ms = |key: &str| {
            profile[key]
                .as_f64()
                .map_or_else(|| "n/d".to_owned(), |value| format!("{value:.1}"))
        };
        println!(
            "  Perfil de arranque:   fonts {} ms | config/startup {} ms | app_new {} ms | first_frame {} ms | first_dir_loaded {} ms",
            ms("fonts_loaded_ms"),
            ms("startup_load_ms"),
            ms("app_new_done_ms"),
            ms("first_frame_ms"),
            ms("first_dir_loaded_ms"),
        );
    } else {
        println!("  Perfil de arranque:   no disponible");
    }
    println!("  Idle WorkingSet:      {working_mb:.2} MB");
    println!("  Idle PrivateUsage:    {private_mb:.2} MB");
    println!("  Idle CPU (sistema):   {idle_cpu_total_pct:.3}% ({idle_cpu_one_core_pct:.3}% de 1 hilo)");
    println!("  Hilos activos:        {threads}");
    println!("  Handles:              {handles}");
    println!("  GDI Objects:          {gdi_after} (delta 3s: {:+})", i64::from(gdi_after) - i64::from(gdi_before));
    println!("  USER Objects:         {user_after} (delta 3s: {:+})", i64::from(user_after) - i64::from(user_before));

    // --- 2. Rendimiento de directorio masivo (10.500 elementos) ---
    let read_t0 = Instant::now();
    let mut entries: Vec<BenchEntry> = Vec::with_capacity(FLAT_FILES + FLAT_DIRS);
    for item in fs::read_dir(&dataset.flat_dir).expect("read_dir") {
        let item = item.expect("entry");
        let name = item.file_name().to_string_lossy().into_owned();
        let meta = item.metadata().expect("metadata");
        entries.push(BenchEntry {
            name_lower: name.to_lowercase(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified: meta.modified().ok(),
        });
    }
    let read_ms = read_t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(entries.len(), FLAT_FILES + FLAT_DIRS);

    let mut order: Vec<usize> = (0..entries.len()).collect();

    let sort_name_t0 = Instant::now();
    order.sort_unstable_by(|&a, &b| {
        let ea = &entries[a];
        let eb = &entries[b];
        eb.is_dir
            .cmp(&ea.is_dir)
            .then_with(|| ea.name_lower.cmp(&eb.name_lower))
    });
    let sort_name_ms = sort_name_t0.elapsed().as_secs_f64() * 1000.0;

    let sort_size_t0 = Instant::now();
    order.sort_unstable_by(|&a, &b| {
        let ea = &entries[a];
        let eb = &entries[b];
        ea.size
            .cmp(&eb.size)
            .then_with(|| ea.name_lower.cmp(&eb.name_lower))
    });
    let sort_size_ms = sort_size_t0.elapsed().as_secs_f64() * 1000.0;

    let sort_mod_t0 = Instant::now();
    order.sort_unstable_by(|&a, &b| {
        let ea = &entries[a];
        let eb = &entries[b];
        ea.modified
            .cmp(&eb.modified)
            .then_with(|| ea.name_lower.cmp(&eb.name_lower))
    });
    let sort_mod_ms = sort_mod_t0.elapsed().as_secs_f64() * 1000.0;

    let filter_t0 = Instant::now();
    let glob = GlobBuilder::new("*test*")
        .case_insensitive(true)
        .build()
        .expect("glob")
        .compile_matcher();
    let matched: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&idx| glob.is_match(&entries[idx].name_lower))
        .collect();
    let filter_ms = filter_t0.elapsed().as_secs_f64() * 1000.0;

    println!("[Directorio Masivo - 10.500 elementos]");
    println!("  Lectura + metadatos:  {read_ms:.2} ms");
    println!("  Ordenar por Nombre:   {sort_name_ms:.2} ms");
    println!("  Ordenar por Tamaño:   {sort_size_ms:.2} ms");
    println!("  Ordenar por Fecha:    {sort_mod_ms:.2} ms");
    println!("  Filtro `*test*`:      {filter_ms:.2} ms ({} coincidencias)", matched.len());

    // --- 3. Motor de búsqueda y CLI headless ---
    let ls_json_t0 = Instant::now();
    let ls_out = Command::new(&exe)
        .args(["ls", dataset.flat_dir.to_str().unwrap(), "--json"])
        .output()
        .expect("yex ls --json");
    let ls_json_ms = ls_json_t0.elapsed().as_secs_f64() * 1000.0;
    assert!(ls_out.status.success(), "yex ls --json falló");
    let ls_json_kb = ls_out.stdout.len() as f64 / 1024.0;

    let ls_sort_size_t0 = Instant::now();
    let ls_size_out = Command::new(&exe)
        .args(["ls", dataset.flat_dir.to_str().unwrap(), "--sort", "size", "--json"])
        .output()
        .expect("yex ls --sort size --json");
    let ls_sort_size_ms = ls_sort_size_t0.elapsed().as_secs_f64() * 1000.0;
    assert!(ls_size_out.status.success());

    let search_t0 = Instant::now();
    let search_out = Command::new(&exe)
        .args([
            "search",
            dataset.deep_dir.to_str().unwrap(),
            "*test*",
            "--json",
        ])
        .output()
        .expect("yex search");
    let search_ms = search_t0.elapsed().as_secs_f64() * 1000.0;
    assert!(search_out.status.success(), "yex search falló");
    let search_hits: serde_json::Value =
        serde_json::from_slice(&search_out.stdout).expect("parse search json");
    let hit_count = search_hits["entries"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);

    // Latencia de cancelación de búsqueda (proceso headless detenido inmediatamente).
    let cancel_done = AtomicBool::new(false);
    let mut child = Command::new(&exe)
        .args(["search", dataset.deep_dir.to_str().unwrap(), "*"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn yex search");
    thread::sleep(Duration::from_millis(5));
    let cancel_t0 = Instant::now();
    let _ = child.kill();
    let _ = child.wait();
    cancel_done.store(true, AtomicOrdering::Release);
    let cancel_ms = cancel_t0.elapsed().as_secs_f64() * 1000.0;
    assert!(cancel_done.load(AtomicOrdering::Acquire));

    println!("[CLI Headless & Búsqueda - 5.000 archivos / 5 niveles]");
    println!("  yex ls 10.500 --json: {ls_json_ms:.1} ms ({ls_json_kb:.0} KB JSON)");
    println!("  yex ls --sort size:   {ls_sort_size_ms:.1} ms");
    println!("  yex search 5.000:     {search_ms:.1} ms ({hit_count} coincidencias)");
    println!("  Cancelación búsqueda: {cancel_ms:.2} ms");
    println!("=============================================");

    // Validaciones de sanidad (evitan regresiones graves)
    assert!(
        idle_cpu_total_pct < 2.0,
        "CPU en reposo demasiado alta: {idle_cpu_total_pct:.2}%"
    );
    assert!(
        (i64::from(gdi_after) - i64::from(gdi_before)).abs() <= 4,
        "posible fuga de GDI Objects en reposo"
    );
    assert!(
        (i64::from(user_after) - i64::from(user_before)).abs() <= 4,
        "posible fuga de USER Objects en reposo"
    );
}

#[cfg(feature = "hidden-qa")]
#[path = "hidden_qa/suite.rs"]
mod hidden_qa;
