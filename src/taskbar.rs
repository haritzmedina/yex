//! Integración con la barra de tareas de Windows y notificaciones nativas.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED, TBPFLAG,
};
use windows::core::{GUID, IUnknown};

const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fd_f344_fd6d_11d0_958a_0060_97c9_a090);

pub(crate) struct TransferTelemetry {
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    finished: AtomicBool,
    pause: Arc<AtomicBool>,
}

impl TransferTelemetry {
    pub(crate) fn new(pause: Arc<AtomicBool>) -> Self {
        Self {
            bytes_done: AtomicU64::new(0),
            bytes_total: AtomicU64::new(0),
            finished: AtomicBool::new(false),
            pause,
        }
    }

    pub(crate) fn update(&self, done: u64, total: u64) {
        self.bytes_done.store(done, Ordering::Relaxed);
        self.bytes_total.store(total, Ordering::Relaxed);
    }

    pub(crate) fn finish(&self) {
        self.finished.store(true, Ordering::Release);
    }
}

pub(crate) fn start_monitor(
    hwnd: isize,
    registry: Arc<Mutex<Vec<Arc<TransferTelemetry>>>>,
    running: Arc<AtomicBool>,
) {
    if running.swap(true, Ordering::SeqCst) {
        return;
    }

    let _ = thread::Builder::new()
        .name("hexplorer-taskbar".to_owned())
        .spawn(move || {
            let mut taskbar = TaskbarProgress::new(hwnd);
            loop {
                let (done, total, paused, empty) = {
                    let Ok(mut entries) = registry.lock() else {
                        break;
                    };
                    entries.retain(|entry| !entry.finished.load(Ordering::Acquire));
                    if entries.is_empty() {
                        (0, 0, false, true)
                    } else {
                        let done = entries
                            .iter()
                            .map(|entry| entry.bytes_done.load(Ordering::Relaxed))
                            .sum();
                        let total = entries
                            .iter()
                            .map(|entry| entry.bytes_total.load(Ordering::Relaxed))
                            .sum();
                        let paused = entries
                            .iter()
                            .all(|entry| entry.pause.load(Ordering::Relaxed));
                        (done, total, paused, false)
                    }
                };

                if empty {
                    taskbar.clear();
                    running.store(false, Ordering::SeqCst);
                    return;
                }

                taskbar.update(done, total.max(1), paused);
                thread::sleep(Duration::from_millis(200));
            }
            running.store(false, Ordering::SeqCst);
        });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TaskbarState {
    #[default]
    NoProgress,
    Normal,
    Paused,
}

pub(crate) struct TaskbarProgress {
    hwnd: isize,
    taskbar: Option<ITaskbarList3>,
    initialized_com: bool,
    state: TaskbarState,
    last_percent: i32,
    last_value_update: Instant,
}

impl TaskbarProgress {
    pub(crate) fn new(hwnd: isize) -> Self {
        let initialized_com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

        let taskbar = unsafe {
            CoCreateInstance(&CLSID_TASKBAR_LIST, None::<&IUnknown>, CLSCTX_ALL)
                .ok()
                .and_then(|taskbar: ITaskbarList3| taskbar.HrInit().ok().map(|()| taskbar))
        };

        Self {
            hwnd,
            taskbar,
            initialized_com,
            state: TaskbarState::NoProgress,
            last_percent: -1,
            last_value_update: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
        }
    }

    pub(crate) fn update(&mut self, completed: u64, total: u64, paused: bool) {
        if self.taskbar.is_none() {
            return;
        }

        let total = total.max(1);
        let completed = completed.min(total);
        let percent = ((completed as f64 / total as f64) * 100.0).floor() as i32;
        let now = Instant::now();

        let desired_state = if paused {
            TaskbarState::Paused
        } else {
            TaskbarState::Normal
        };
        if self.state != desired_state {
            self.set_state(desired_state);
        }

        let Some(taskbar) = &self.taskbar else {
            return;
        };
        let percent_changed = (percent - self.last_percent).abs() >= 1;
        if percent_changed
            || now.duration_since(self.last_value_update) >= Duration::from_millis(250)
        {
            let _ = unsafe { taskbar.SetProgressValue(self.hwnd(), completed, total) };
            self.last_percent = percent;
            self.last_value_update = now;
        }
    }

    pub(crate) fn clear(&mut self) {
        self.set_state(TaskbarState::NoProgress);
        self.last_percent = -1;
    }

    fn set_state(&mut self, state: TaskbarState) {
        if self.state == state {
            return;
        }
        let Some(taskbar) = &self.taskbar else {
            return;
        };
        let flag: TBPFLAG = match state {
            TaskbarState::NoProgress => TBPF_NOPROGRESS,
            TaskbarState::Normal => TBPF_NORMAL,
            TaskbarState::Paused => TBPF_PAUSED,
        };
        let _ = unsafe { taskbar.SetProgressState(self.hwnd(), flag) };
        self.state = state;
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut c_void)
    }
}

pub(crate) fn notify_native(hwnd: isize, title: &str, body: &str, error: bool) {
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};

    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd as *mut c_void,
        uID: 0x4845_5850,
        uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
        hIcon: unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) },
        dwInfoFlags: if error { NIIF_WARNING } else { NIIF_INFO },
        Anonymous: NOTIFYICONDATAW_0 { uTimeout: 6000 },
        ..Default::default()
    };
    set_wide(&mut data.szTip, "hexplorer");
    set_wide(&mut data.szInfoTitle, title);
    set_wide(&mut data.szInfo, body);

    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
    if added == 0 {
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    // El icono solo existe para mostrar la notificación. Se retira tras un
    // breve margen para no dejar una entrada huérfana en la bandeja.
    std::thread::sleep(std::time::Duration::from_millis(750));
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

impl Drop for TaskbarProgress {
    fn drop(&mut self) {
        self.clear();
        self.taskbar = None;
        if self.initialized_com {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn set_wide(destination: &mut [u16], text: &str) {
    let mut index = 0usize;
    for unit in text.encode_utf16() {
        if index + 1 >= destination.len() {
            break;
        }
        destination[index] = unit;
        index += 1;
    }
    destination[index] = 0;
}
