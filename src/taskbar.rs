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
    if !try_claim_monitor(&registry, &running) {
        return;
    }

    let thread_running = Arc::clone(&running);
    let spawn_result = thread::Builder::new()
        .name("yex-taskbar".to_owned())
        .spawn(move || {
            let mut taskbar = TaskbarProgress::new(hwnd);
            loop {
                let Some((done, total, paused)) =
                    poll_registry_snapshot(&registry, &thread_running)
                else {
                    taskbar.clear();
                    return;
                };

                taskbar.update(done, total.max(1), paused);
                thread::sleep(Duration::from_millis(200));
            }
        });

    if spawn_result.is_err() {
        running.store(false, Ordering::Release);
    }
}

/// Adquiere de forma atómica el estado `running` bajo el mismo `Mutex` que protege
/// `registry`, eliminando la condición de carrera al terminar el hilo monitor.
fn try_claim_monitor(
    registry: &Mutex<Vec<Arc<TransferTelemetry>>>,
    running: &AtomicBool,
) -> bool {
    let Ok(entries) = registry.lock() else {
        return false;
    };
    if entries.is_empty() || running.load(Ordering::Acquire) {
        return false;
    }
    running.store(true, Ordering::Release);
    true
}

/// Toma una instantánea del progreso agregado. Si no quedan transferencias activas,
/// libera `running` **antes** de soltar el `Mutex` para evitar perder registros nuevos.
fn poll_registry_snapshot(
    registry: &Mutex<Vec<Arc<TransferTelemetry>>>,
    running: &AtomicBool,
) -> Option<(u64, u64, bool)> {
    let Ok(mut entries) = registry.lock() else {
        running.store(false, Ordering::Release);
        return None;
    };
    entries.retain(|entry| !entry.finished.load(Ordering::Acquire));
    if entries.is_empty() {
        running.store(false, Ordering::Release);
        return None;
    }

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
    Some((done, total, paused))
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
        // SAFETY: Inicialización COM STA en el hilo dedicado del monitor; emparejada con `CoUninitialize` en `Drop`.
        let initialized_com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

        // SAFETY: COM ha sido inicializado en este hilo y `CLSID_TASKBAR_LIST` es el CLSID estándar de `ITaskbarList3`.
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
            // SAFETY: `taskbar` es una instancia COM inicializada con `HrInit` y `self.hwnd()` es el HWND de la ventana.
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
        // SAFETY: `taskbar` es una instancia COM inicializada y `flag` es un valor válido de `TBPFLAG`.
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
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
        hWnd: hwnd as *mut c_void,
        uID: 0x4845_5850,
        uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
        // SAFETY: `IDI_APPLICATION` es un recurso de icono predefinido de Windows con módulo nulo.
        hIcon: unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) },
        dwInfoFlags: if error { NIIF_WARNING } else { NIIF_INFO },
        Anonymous: NOTIFYICONDATAW_0 { uTimeout: 6000 },
        ..Default::default()
    };
    set_wide(&mut data.szTip, "yex");
    set_wide(&mut data.szInfoTitle, title);
    set_wide(&mut data.szInfo, body);

    // SAFETY: `data` tiene `cbSize` válido y todas sus cadenas UTF-16 terminadas en nulo.
    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
    if added == 0 {
        // SAFETY: Mismo `data` válido para modificar la notificación existente.
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    // El icono solo existe para mostrar la notificación. Se retira tras un
    // breve margen para no dejar una entrada huérfana en la bandeja.
    std::thread::sleep(std::time::Duration::from_millis(750));
    // SAFETY: Retira el icono de notificación previamente registrado con el mismo `hWnd` y `uID`.
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

impl Drop for TaskbarProgress {
    fn drop(&mut self) {
        self.clear();
        self.taskbar = None;
        if self.initialized_com {
            // SAFETY: Empareja `CoInitializeEx` en el mismo hilo tras soltar el objeto COM `self.taskbar`.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_claim_and_release_are_synchronized_under_registry_mutex() {
        let registry = Mutex::new(Vec::new());
        let running = AtomicBool::new(false);

        // Sin transferencias no debe reclamar el monitor.
        assert!(!try_claim_monitor(&registry, &running));
        assert!(!running.load(Ordering::Acquire));

        let telemetry = Arc::new(TransferTelemetry::new(Arc::new(AtomicBool::new(false))));
        telemetry.update(50, 100);
        registry.lock().unwrap().push(Arc::clone(&telemetry));

        // Primer reclamo exitoso; un segundo reclamo simultáneo se ignora.
        assert!(try_claim_monitor(&registry, &running));
        assert!(!try_claim_monitor(&registry, &running));
        assert_eq!(
            poll_registry_snapshot(&registry, &running),
            Some((50, 100, false))
        );

        // Al terminar la transferencia, `poll_registry_snapshot` libera `running` bajo el lock.
        telemetry.finish();
        assert_eq!(poll_registry_snapshot(&registry, &running), None);
        assert!(!running.load(Ordering::Acquire));

        // Una nueva transferencia inmediata puede volver a reclamar el monitor sin perderse.
        let next = Arc::new(TransferTelemetry::new(Arc::new(AtomicBool::new(true))));
        next.update(10, 20);
        registry.lock().unwrap().push(next);
        assert!(try_claim_monitor(&registry, &running));
        assert_eq!(
            poll_registry_snapshot(&registry, &running),
            Some((10, 20, true))
        );
    }
}
