//! Puente con el portapapeles de archivos de Windows (`CF_HDROP` y OLE `IDataObject`).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::mem::ManuallyDrop;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use clipboard_win::formats::{CF_HDROP, FileList, RawData};
use clipboard_win::{Clipboard, get_clipboard, register_format};
use eframe::egui;
use windows::Win32::Foundation::{FILETIME, HANDLE, HGLOBAL, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::SetFileTime;
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IDataObject, IStream, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
    TYMED_ISTREAM,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    OleFlushClipboard, OleGetClipboard, OleInitialize, OleIsCurrentClipboard, OleSetClipboard,
    OleUninitialize, ReleaseStgMedium,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, FD_WRITESTIME, FILEDESCRIPTORW, ILCreateFromPathW, ILFree,
    SHCreateShellItemArrayFromIDLists,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    TranslateMessage, WM_APP, WM_QUIT,
};
use windows::core::PCWSTR;
use windows_sys::Win32::System::DataExchange::{
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};

use crate::fs_ops::FsMessage;

const PREFERRED_DROP_EFFECT: &str = "Preferred DropEffect";
const PERFORMED_DROP_EFFECT: &str = "Performed DropEffect";
const PASTE_SUCCEEDED: &str = "Paste Succeeded";
const DROPEFFECT_NONE: u32 = 0;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

const STREAM_CHUNK_SIZE: usize = 65536;
const MAX_DESCRIPTOR_BYTES: usize = 64 * 1024 * 1024;
const WORKER_WAKE_MESSAGE: u32 = WM_APP + 1;
const EXIT_FLUSH_TIMEOUT_MS: u64 = 750;

// Descriptores empaquetados (`#[repr(C, packed(1))]`) de FILEDESCRIPTORW.
const FILEDESCRIPTOR_SIZE: usize = std::mem::size_of::<FILEDESCRIPTORW>();
const FILEDESCRIPTOR_FLAGS_OFFSET: usize = 0;
const FILEDESCRIPTOR_ATTRIBUTES_OFFSET: usize = 36;
const FILEDESCRIPTOR_LAST_WRITE_OFFSET: usize = 56;
const FILEDESCRIPTOR_NAME_OFFSET: usize = 72;
const FILEDESCRIPTOR_NAME_CHARS: usize = 260;

static FILE_GROUP_DESCRIPTOR_FORMAT: OnceLock<u16> = OnceLock::new();
static FILE_CONTENTS_FORMAT: OnceLock<u16> = OnceLock::new();
static PREFERRED_DROP_EFFECT_FORMAT: OnceLock<u16> = OnceLock::new();
static PERFORMED_DROP_EFFECT_FORMAT: OnceLock<u16> = OnceLock::new();
static PASTE_SUCCEEDED_FORMAT: OnceLock<u16> = OnceLock::new();
static CLIPBOARD_WORKER: OnceLock<ClipboardWorker> = OnceLock::new();

/// Indica si el portapapeles nativo contiene una lista de archivos.
pub fn is_file_list_available() -> bool {
    let has_hdrop = clipboard_win::is_format_avail(CF_HDROP);
    let has_fgdw = is_clipboard_format_available(file_group_descriptor_format());
    clipboard_has_pasteable_files(has_hdrop, has_fgdw)
}

pub(crate) fn clipboard_has_pasteable_files(has_hdrop: bool, has_fgdw: bool) -> bool {
    has_hdrop || has_fgdw
}

fn register_clipboard_format(name: &str) -> u16 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` es una cadena UTF-16 terminada en nulo válida durante toda la llamada.
    let raw = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    u16::try_from(raw).unwrap_or(0)
}

pub(crate) fn file_group_descriptor_format() -> u16 {
    *FILE_GROUP_DESCRIPTOR_FORMAT.get_or_init(|| register_clipboard_format("FileGroupDescriptorW"))
}

fn file_contents_format() -> u16 {
    *FILE_CONTENTS_FORMAT.get_or_init(|| register_clipboard_format("FileContents"))
}

fn preferred_drop_effect_format() -> u16 {
    *PREFERRED_DROP_EFFECT_FORMAT.get_or_init(|| register_clipboard_format(PREFERRED_DROP_EFFECT))
}

fn performed_drop_effect_format() -> u16 {
    *PERFORMED_DROP_EFFECT_FORMAT.get_or_init(|| register_clipboard_format(PERFORMED_DROP_EFFECT))
}

fn paste_succeeded_format() -> u16 {
    *PASTE_SUCCEEDED_FORMAT.get_or_init(|| register_clipboard_format(PASTE_SUCCEEDED))
}

fn is_clipboard_format_available(format_id: u16) -> bool {
    if format_id == 0 {
        return false;
    }
    // SAFETY: `IsClipboardFormatAvailable` solo consulta la tabla global de formatos del portapapeles.
    unsafe { IsClipboardFormatAvailable(u32::from(format_id)) != 0 }
}

fn clipboard_sequence() -> u32 {
    // SAFETY: `GetClipboardSequenceNumber` solo consulta un contador global del sistema.
    unsafe { GetClipboardSequenceNumber() }
}

/// Notifica al propietario del portapapeles que el movimiento optimizado se completó
/// y limpia la lista de archivos en segundo plano si el usuario no cambió el portapapeles.
pub fn spawn_notify_optimized_move_succeeded() {
    let sequence = clipboard_sequence();
    thread::spawn(move || {
        let _ = dispatch_command(WorkerCommand::ClearIfSequence { sequence });
    });
}

pub fn spawn_read_file_list(ctx: egui::Context, tx: Sender<FsMessage>, target_dir: PathBuf) {
    thread::spawn(move || {
        let has_hdrop = clipboard_win::is_format_avail(CF_HDROP);
        let has_fgdw = is_clipboard_format_available(file_group_descriptor_format());
        if !has_hdrop && clipboard_has_pasteable_files(has_hdrop, has_fgdw) {
            let result = extract_virtual_clipboard(&target_dir);
            let _ = tx.send(FsMessage::VirtualFilesPasted { target_dir, result });
            ctx.request_repaint();
            return;
        }
        let native = if has_hdrop {
            read_file_list()
        } else {
            None
        };
        let _ = tx.send(FsMessage::ClipboardRead { target_dir, native });
        ctx.request_repaint();
    });
}

/// Lee una lista de archivos del portapapeles nativo. Devuelve las rutas y si
/// el origen solicitó moverlas (`DROPEFFECT_MOVE`).
fn read_file_list() -> Option<(Vec<PathBuf>, bool)> {
    if !is_file_list_available() {
        return None;
    }

    let paths: Vec<String> = get_clipboard(FileList).ok()?;
    let paths: Vec<PathBuf> = paths
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    if paths.is_empty() {
        return None;
    }

    let move_effect = register_format(PREFERRED_DROP_EFFECT)
        .and_then(|format| get_clipboard::<Vec<u8>, _>(RawData(format.get())).ok())
        .is_some_and(|bytes| drop_effect_is_move(&bytes));

    Some((paths, move_effect))
}

/// Copia o corta una lista de rutas hacia el Explorador de Windows.
pub fn spawn_set_file_list(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    paths: Vec<PathBuf>,
    move_effect: bool,
) {
    thread::spawn(move || {
        let (reply_tx, reply_rx) = mpsc::channel();
        let result = if dispatch_command(WorkerCommand::SetFiles {
            paths,
            move_effect,
            reply: reply_tx,
        }) {
            reply_rx.recv().unwrap_or_else(|_| {
                Err("El hilo del portapapeles OLE no respondió.".to_owned())
            })
        } else {
            Err("No se pudo iniciar el hilo del portapapeles OLE.".to_owned())
        };
        if let Err(err) = result {
            let _ = tx.send(FsMessage::Notice {
                text: format!(
                    "No se pudo escribir la lista de archivos en el portapapeles de Windows: {err}"
                ),
                is_error: true,
            });
            ctx.request_repaint();
        }
    });
}

/// Vuelca el `IDataObject` OLE al portapapeles antes de cerrar y termina el hilo STA.
pub fn flush_on_exit() {
    let Some(worker) = CLIPBOARD_WORKER.get() else {
        return;
    };
    let (reply_tx, reply_rx) = mpsc::channel();
    if !dispatch_command(WorkerCommand::FlushAndExit { reply: reply_tx }) {
        return;
    }
    let completed = reply_rx
        .recv_timeout(Duration::from_millis(EXIT_FLUSH_TIMEOUT_MS))
        .is_ok();
    if !completed {
        // SAFETY: `thread_id` identifica el hilo worker; `WM_QUIT` solicita su salida ordenada.
        unsafe {
            let _ = PostThreadMessageW(worker.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        return;
    }
    let handle = worker
        .handle
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}

pub(crate) fn set_file_list(paths: &[PathBuf], move_effect: bool) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }

    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let _clipboard = Clipboard::new_attempts(10)
        .map_err(|err| format!("no se pudo abrir el portapapeles: {err}"))?;
    clipboard_win::empty().map_err(|err| format!("no se pudo vaciar el portapapeles: {err}"))?;
    clipboard_win::raw::set_file_list(&paths)
        .map_err(|err| format!("no se pudo establecer CF_HDROP: {err}"))?;

    if let Some(format) = register_format(PREFERRED_DROP_EFFECT) {
        let effect = if move_effect {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        let _ = clipboard_win::raw::set_without_clear(format.get(), &effect.to_le_bytes());
    }

    Ok(())
}

/// Detecta Ctrl+V incluso cuando egui-winit consume el atajo porque el
/// portapapeles solo contiene `CF_HDROP` y ningún texto.
#[cfg(windows)]
pub fn ctrl_v_is_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_V};

    // SAFETY: `GetAsyncKeyState` acepta códigos de tecla virtual estándar sin precondiciones de memoria.
    unsafe {
        (GetAsyncKeyState(i32::from(VK_CONTROL)) as u16 & 0x8000) != 0
            && (GetAsyncKeyState(i32::from(VK_V)) as u16 & 0x8000) != 0
    }
}

#[cfg(not(windows))]
pub fn ctrl_v_is_down() -> bool {
    false
}

fn drop_effect_is_move(bytes: &[u8]) -> bool {
    bytes
        .get(..4)
        .and_then(|bytes| bytes.try_into().ok())
        .is_some_and(|bytes| u32::from_le_bytes(bytes) == DROPEFFECT_MOVE)
}

struct OleGuard {
    initialized: bool,
}

impl OleGuard {
    fn new() -> Result<Self, String> {
        // SAFETY: Inicializa OLE en un apartamento STA en el hilo worker dedicado actual.
        match unsafe { OleInitialize(None) } {
            Ok(()) => Ok(Self { initialized: true }),
            Err(err) => Err(format!("No se pudo inicializar OLE: {err}")),
        }
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Empareja la llamada correcta a `OleInitialize` en el mismo hilo STA.
            unsafe {
                OleUninitialize();
            }
        }
    }
}

struct OwnedHgmem(Option<HGLOBAL>);

impl OwnedHgmem {
    fn new(hglobal: HGLOBAL) -> Self {
        Self(Some(hglobal))
    }

    fn release(&mut self) -> Option<HGLOBAL> {
        self.0.take()
    }
}

impl Drop for OwnedHgmem {
    fn drop(&mut self) {
        if let Some(hglobal) = self.0.take()
            && !hglobal.0.is_null()
        {
            // SAFETY: `hglobal` fue asignado con `GlobalAlloc` y es propiedad exclusiva de esta guarda.
            unsafe {
                let _ = windows_sys::Win32::Foundation::GlobalFree(hglobal.0);
            }
        }
    }
}

struct GlobalLockGuard {
    hglobal: HGLOBAL,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    fn lock(hglobal: HGLOBAL) -> Result<Self, String> {
        if hglobal.0.is_null() {
            return Err("Bloque de memoria global nulo.".to_owned());
        }
        // SAFETY: `hglobal` es un handle HGLOBAL válido que esta guarda bloquea hasta su `Drop`.
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return Err("No se pudo bloquear la memoria global.".to_owned());
        }
        Ok(Self { hglobal, ptr })
    }

    fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Equilibra `GlobalLock` sobre el mismo `hglobal`; se ignora el valor de retorno.
        unsafe {
            let _ = GlobalUnlock(self.hglobal);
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

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for OwnedStgMedium {
    fn drop(&mut self) {
        if self.armed {
            // SAFETY: `medium` fue entregado por COM o creado por nosotros y aún no se ha transferido.
            unsafe {
                ReleaseStgMedium(&raw mut self.medium);
            }
        }
    }
}

struct OwnedPidl(Option<*mut ITEMIDLIST>);

impl OwnedPidl {
    fn as_const_ptr(&self) -> *const ITEMIDLIST {
        match self.0 {
            Some(pidl) => pidl.cast_const(),
            None => std::ptr::null(),
        }
    }
}

impl Drop for OwnedPidl {
    fn drop(&mut self) {
        if let Some(pidl) = self.0.take() {
            // SAFETY: `pidl` fue creado por `ILCreateFromPathW` y es propiedad exclusiva de esta guarda.
            unsafe {
                ILFree(Some(pidl as *const ITEMIDLIST));
            }
        }
    }
}

struct OwnedClipboard {
    data_object: IDataObject,
    sequence: u32,
}

#[derive(Default)]
struct WorkerState {
    owned: Option<OwnedClipboard>,
}

enum WorkerCommand {
    SetFiles {
        paths: Vec<PathBuf>,
        move_effect: bool,
        reply: Sender<Result<(), String>>,
    },
    ClearIfSequence {
        sequence: u32,
    },
    FlushAndExit {
        reply: Sender<()>,
    },
}

struct ClipboardWorker {
    thread_id: u32,
    queue: Arc<Mutex<VecDeque<WorkerCommand>>>,
    handle: Mutex<Option<thread::JoinHandle<()>>>,
}

fn clipboard_worker() -> &'static ClipboardWorker {
    CLIPBOARD_WORKER.get_or_init(|| {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let worker_queue = Arc::clone(&queue);
        let (thread_id_tx, thread_id_rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("yex-clipboard-ole".to_owned())
            .spawn(move || worker_main(worker_queue, thread_id_tx))
            .ok();
        let thread_id = thread_id_rx.recv().unwrap_or(0);
        ClipboardWorker {
            thread_id,
            queue,
            handle: Mutex::new(handle),
        }
    })
}

fn dispatch_command(command: WorkerCommand) -> bool {
    let worker = clipboard_worker();
    if worker.thread_id == 0 {
        drop(command);
        return false;
    }
    {
        let mut queue = worker
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push_back(command);
    }
    // SAFETY: `thread_id` pertenece al hilo STA cuya cola de mensajes ya fue creada.
    if unsafe { PostThreadMessageW(worker.thread_id, WORKER_WAKE_MESSAGE, WPARAM(0), LPARAM(0)) }.is_err() {
        let mut queue = worker
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.clear();
        return false;
    }
    true
}

fn worker_main(queue: Arc<Mutex<VecDeque<WorkerCommand>>>, thread_id_tx: Sender<u32>) {
    let mut message = MSG::default();
    // SAFETY: Fuerza la creación de la cola de mensajes del hilo antes de inicializar OLE y
    // publicar su id.
    unsafe {
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
    }

    // OLE debe quedar inicializado en el apartamento STA antes de que otro hilo publique
    // comandos o de que COM cree la ventana principal del hilo.
    let ole_guard = OleGuard::new();
    let ole_ready = ole_guard.is_ok();

    // SAFETY: `GetCurrentThreadId` solo consulta el identificador del hilo actual.
    let thread_id = unsafe { GetCurrentThreadId() };
    let _ = thread_id_tx.send(thread_id);

    let mut state = WorkerState::default();
    loop {
        // SAFETY: `GetMessageW` bloquea en la cola del hilo sin consumo de CPU; `message` es un
        // `MSG` válido en pila.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
        if message.hwnd.0.is_null() && message.message == WORKER_WAKE_MESSAGE {
            let commands = {
                let mut guard = queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.drain(..).collect::<Vec<_>>()
            };
            if process_commands(&mut state, ole_ready, commands) {
                break;
            }
        } else {
            // SAFETY: `message` proviene de esta cola Win32; se traduce y despacha para que OLE
            // y COM atiendan los mensajes de la ventana principal (RPC entrante de Explorer,
            // `rdpclip.exe`, etc.).
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    // `state` se libera antes que `ole_guard` por orden inverso de declaración.
}

fn process_commands(
    state: &mut WorkerState,
    ole_ready: bool,
    commands: Vec<WorkerCommand>,
) -> bool {
    for command in commands {
        match command {
            WorkerCommand::SetFiles {
                paths,
                move_effect,
                reply,
            } => {
                let result = set_files_on_clipboard(state, ole_ready, &paths, move_effect);
                let _ = reply.send(result);
            }
            WorkerCommand::ClearIfSequence { sequence } => {
                clear_if_sequence(state, ole_ready, sequence);
            }
            WorkerCommand::FlushAndExit { reply } => {
                flush_if_owner(state);
                let _ = reply.send(());
                return true;
            }
        }
    }
    false
}

fn set_files_on_clipboard(
    state: &mut WorkerState,
    ole_ready: bool,
    paths: &[PathBuf],
    move_effect: bool,
) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if ole_ready {
        match set_file_list_ole(paths, move_effect) {
            Ok(data_object) => {
                state.owned = Some(OwnedClipboard {
                    data_object,
                    sequence: clipboard_sequence(),
                });
                return Ok(());
            }
            Err(ole_error) => {
                // SAFETY: OLE está inicializado en este hilo STA; se suelta cualquier propiedad
                // anterior antes de usar el respaldo CF_HDROP.
                unsafe {
                    let _ = OleSetClipboard(None::<&IDataObject>);
                }
                state.owned = None;
                return set_file_list(paths, move_effect).map_err(|fallback_error| {
                    format!(
                        "No se pudo usar el portapapeles OLE ({ole_error}) ni el respaldo CF_HDROP ({fallback_error})"
                    )
                });
            }
        }
    }
    state.owned = None;
    set_file_list(paths, move_effect).map_err(|fallback_error| {
        format!("No se pudo inicializar OLE; respaldo CF_HDROP: {fallback_error}")
    })
}

fn flush_if_owner(state: &mut WorkerState) {
    let Some(owned) = state.owned.take() else {
        return;
    };
    let sequence_matches = clipboard_sequence() == owned.sequence;
    // SAFETY: OLE está inicializado en este hilo STA y `owned.data_object` es un COM válido.
    let is_current = unsafe { OleIsCurrentClipboard(&owned.data_object) }.is_ok();
    if sequence_matches || is_current {
        // SAFETY: Seguimos siendo propietarios del portapapeles OLE en este hilo STA.
        let _ = unsafe { OleFlushClipboard() };
    }
}

fn clear_if_sequence(state: &mut WorkerState, ole_ready: bool, expected_sequence: u32) {
    if clipboard_sequence() != expected_sequence || !is_file_list_available() {
        return;
    }
    if ole_ready {
        // SAFETY: OLE está inicializado en este hilo STA dedicado; `OleGetClipboard` devuelve un
        // `IDataObject` con referencia propia que se libera al salir del ámbito.
        if let Ok(data_object) = unsafe { OleGetClipboard() } {
            notify_optimized_move_data_object(&data_object);
        }
    }
    let had_ole_owner = state.owned.take().is_some();
    if had_ole_owner {
        // SAFETY: OLE está inicializado en este hilo STA.
        let _ = unsafe { OleSetClipboard(None::<&IDataObject>) };
    }
    if let Ok(_clipboard) = Clipboard::new_attempts(10) {
        let _ = clipboard_win::empty();
    }
}

/// Construye el `IDataObject` OLE del Shell para una lista de rutas normalizadas.
pub(crate) fn build_shell_data_object(paths: &[PathBuf]) -> Result<IDataObject, String> {
    use std::os::windows::ffi::OsStrExt;

    if paths.is_empty() {
        return Err("La lista de rutas está vacía.".to_owned());
    }

    let mut owned_pidls = Vec::with_capacity(paths.len());
    let mut pidl_ptrs = Vec::with_capacity(paths.len());
    for path in paths {
        let normalized = crate::shell::normalize_shell_path(path);
        let wide: Vec<u16> = normalized
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` es UTF-16 terminada en nulo; `ILCreateFromPathW` asigna un PIDL liberado
        // por `OwnedPidl`.
        let pidl = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        if pidl.is_null() {
            return Err(format!("No se pudo crear el PIDL de «{}»", path.display()));
        }
        let owned = OwnedPidl(Some(pidl));
        pidl_ptrs.push(owned.as_const_ptr());
        owned_pidls.push(owned);
    }

    // SAFETY: Todos los punteros de `pidl_ptrs` siguen vivos en `owned_pidls` durante la llamada.
    let array = unsafe { SHCreateShellItemArrayFromIDLists(&pidl_ptrs) }
        .map_err(|err| format!("No se pudo crear el IShellItemArray: {err}"))?;
    // SAFETY: `array` es un objeto COM válido y devuelve un IDataObject con referencia propia.
    let data_object: IDataObject = unsafe { array.BindToHandler(None, &BHID_DataObject) }
        .map_err(|err| format!("No se pudo obtener el IDataObject del Shell: {err}"))?;
    Ok(data_object)
}

fn set_file_list_ole(paths: &[PathBuf], move_effect: bool) -> Result<IDataObject, String> {
    let data_object = build_shell_data_object(paths)?;

    let effect: u32 = if move_effect {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let mut medium = OwnedStgMedium::new(stgmedium_from_bytes(&effect.to_le_bytes())?);
    let format_id = preferred_drop_effect_format();
    if format_id == 0 {
        return Err("No se pudo registrar el formato Preferred DropEffect.".to_owned());
    }
    let formatetc = FORMATETC {
        cfFormat: format_id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: `data_object` es COM válido; `formatetc` y `medium` viven durante la llamada; con
    // `fRelease=true` el objeto toma la propiedad del STGMEDIUM si la llamada tiene éxito.
    unsafe { data_object.SetData(&formatetc, medium.as_ref(), true) }
        .map_err(|err| format!("No se pudo añadir Preferred DropEffect: {err}"))?;
    medium.disarm();

    // SAFETY: OLE está inicializado en este hilo STA y `data_object` es un IDataObject válido.
    unsafe { OleSetClipboard(&data_object) }
        .map_err(|err| format!("No se pudo publicar el IDataObject en el portapapeles: {err}"))?;
    Ok(data_object)
}

fn stgmedium_from_bytes(data: &[u8]) -> Result<STGMEDIUM, String> {
    let length = data.len().max(1);
    // SAFETY: Reserva un bloque HGLOBAL movible del tamaño solicitado.
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, length) }
        .map_err(|err| format!("No se pudo reservar memoria global: {err}"))?;
    if hglobal.0.is_null() {
        return Err("GlobalAlloc devolvió un puntero nulo.".to_owned());
    }
    let mut owned = OwnedHgmem::new(hglobal);
    {
        let guard = GlobalLockGuard::lock(hglobal)?;
        if !data.is_empty() {
            // SAFETY: `guard` apunta a al menos `length >= data.len()` bytes escribibles.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    data.as_ptr(),
                    guard.as_ptr().cast::<u8>(),
                    data.len(),
                );
            }
        }
    }
    let Some(hglobal) = owned.release() else {
        return Err("La memoria global se liberó antes de transferirla.".to_owned());
    };
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: hglobal },
        pUnkForRelease: ManuallyDrop::new(None),
    })
}

fn set_drop_effect_on_data_object(
    data_object: &IDataObject,
    format_id: u16,
    effect: u32,
) -> Result<(), String> {
    if format_id == 0 {
        return Err("No se pudo registrar el formato de efecto de arrastre.".to_owned());
    }
    let formatetc = FORMATETC {
        cfFormat: format_id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut medium = OwnedStgMedium::new(stgmedium_from_bytes(&effect.to_le_bytes())?);
    // SAFETY: `data_object` es COM válido; `formatetc` y `medium` viven durante la llamada; con
    // `fRelease=true` el objeto toma la propiedad del STGMEDIUM si la llamada tiene éxito.
    let result = unsafe { data_object.SetData(&formatetc, medium.as_ref(), true) };
    match result {
        Ok(()) => {
            medium.disarm();
            Ok(())
        }
        Err(err) => Err(format!(
            "No se pudo escribir el efecto de arrastre en el IDataObject: {err}"
        )),
    }
}

fn read_preferred_drop_effect(data_object: &IDataObject) -> u32 {
    let format_id = preferred_drop_effect_format();
    if format_id == 0 {
        return DROPEFFECT_COPY;
    }
    let formatetc = FORMATETC {
        cfFormat: format_id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: `data_object` es COM válido y `formatetc` vive durante toda la llamada.
    let Ok(medium) = (unsafe { data_object.GetData(&formatetc) }) else {
        return DROPEFFECT_COPY;
    };
    let medium = OwnedStgMedium::new(medium);
    let Some(bytes) = medium_bytes(&medium, 16)
        .ok()
        .and_then(|bytes| bytes.get(..4).and_then(|slice| <[u8; 4]>::try_from(slice).ok()))
    else {
        return DROPEFFECT_COPY;
    };
    u32::from_le_bytes(bytes)
}

pub(crate) fn notify_optimized_move_data_object(data_object: &IDataObject) {
    let _ = set_drop_effect_on_data_object(
        data_object,
        performed_drop_effect_format(),
        DROPEFFECT_NONE,
    );
    let _ = set_drop_effect_on_data_object(
        data_object,
        paste_succeeded_format(),
        DROPEFFECT_MOVE,
    );
}

fn extract_virtual_clipboard(target_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let _ole_guard = OleGuard::new()?;
    // SAFETY: OLE está inicializado en este hilo worker STA dedicado.
    let data_object = unsafe { OleGetClipboard() }
        .map_err(|err| format!("No se pudo obtener el portapapeles OLE: {err}"))?;
    extract_virtual_files_from_data_object(&data_object, target_dir)
}

pub(crate) fn sanitize_virtual_relative_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("La ruta virtual está vacía.".to_owned());
    }
    if raw.contains('\0') {
        return Err("La ruta virtual contiene un carácter NUL.".to_owned());
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err("La ruta virtual no puede ser absoluta ni UNC.".to_owned());
    }
    if raw.contains(':') {
        return Err("La ruta virtual no puede contener prefijo de unidad o dos puntos.".to_owned());
    }

    let mut result = PathBuf::new();
    for component in raw.split(['/', '\\']) {
        if component.is_empty() {
            return Err("La ruta virtual contiene un nombre vacío.".to_owned());
        }
        if component == "." {
            continue;
        }
        if component == ".." {
            return Err("La ruta virtual no puede contener «..».".to_owned());
        }
        if component.chars().any(|ch| {
            ch.is_control() || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*')
        }) {
            return Err("La ruta virtual contiene caracteres no válidos.".to_owned());
        }
        if component.ends_with('.') || component.ends_with(' ') {
            return Err("La ruta virtual termina con un punto o espacio no válido.".to_owned());
        }
        if is_reserved_windows_name(component) {
            return Err("La ruta virtual usa un nombre reservado de Windows.".to_owned());
        }
        result.push(component);
    }

    if result.as_os_str().is_empty() {
        return Err("La ruta virtual no contiene ningún nombre válido.".to_owned());
    }
    if result
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("La ruta virtual no es relativa y segura.".to_owned());
    }
    Ok(result)
}

fn is_reserved_windows_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = upper.as_bytes();
    bytes.len() == 4
        && (bytes.starts_with(b"COM") || bytes.starts_with(b"LPT"))
        && bytes[3].is_ascii_digit()
        && bytes[3] != b'0'
}

fn is_strictly_within(path: &Path, root: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    !relative.as_os_str().is_empty()
        && relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

struct VirtualEntry {
    name: String,
    attributes: u32,
    flags: u32,
    last_write_time: u64,
    index: usize,
}

fn parse_file_group_descriptor(bytes: &[u8]) -> Result<Vec<VirtualEntry>, String> {
    let item_count = read_u32_le(bytes, 0)
        .ok_or_else(|| "FILEGROUPDESCRIPTORW truncado.".to_owned())?;
    let item_count =
        usize::try_from(item_count).map_err(|_| "Número de elementos inválido.".to_owned())?;
    let descriptors_len = item_count
        .checked_mul(FILEDESCRIPTOR_SIZE)
        .ok_or_else(|| "FILEGROUPDESCRIPTORW demasiado grande.".to_owned())?;
    let required = 4usize
        .checked_add(descriptors_len)
        .ok_or_else(|| "FILEGROUPDESCRIPTORW demasiado grande.".to_owned())?;
    if required > bytes.len() {
        return Err("FILEGROUPDESCRIPTORW truncado o con tamaño incoherente.".to_owned());
    }

    let mut entries = Vec::with_capacity(item_count.min(4096));
    for index in 0..item_count {
        let offset = 4 + index * FILEDESCRIPTOR_SIZE;
        let flags = read_u32_le(bytes, offset + FILEDESCRIPTOR_FLAGS_OFFSET)
            .ok_or_else(|| "FILEDESCRIPTORW truncado.".to_owned())?;
        let attributes = read_u32_le(bytes, offset + FILEDESCRIPTOR_ATTRIBUTES_OFFSET)
            .ok_or_else(|| "FILEDESCRIPTORW truncado.".to_owned())?;
        let low = read_u32_le(bytes, offset + FILEDESCRIPTOR_LAST_WRITE_OFFSET)
            .ok_or_else(|| "FILEDESCRIPTORW truncado.".to_owned())?;
        let high = read_u32_le(bytes, offset + FILEDESCRIPTOR_LAST_WRITE_OFFSET + 4)
            .ok_or_else(|| "FILEDESCRIPTORW truncado.".to_owned())?;
        let last_write_time = (u64::from(high) << 32) | u64::from(low);

        let name_start = offset + FILEDESCRIPTOR_NAME_OFFSET;
        let name_end = name_start + FILEDESCRIPTOR_NAME_CHARS * 2;
        let name_bytes = bytes
            .get(name_start..name_end)
            .ok_or_else(|| "FILEDESCRIPTORW sin nombre completo.".to_owned())?;
        let mut units = Vec::new();
        for chunk in name_bytes.as_chunks::<2>().0 {
            let unit = u16::from_le_bytes(*chunk);
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        let name = String::from_utf16(&units)
            .map_err(|_| "Nombre de archivo virtual UTF-16 inválido.".to_owned())?;
        entries.push(VirtualEntry {
            name,
            attributes,
            flags,
            last_write_time,
            index,
        });
    }
    Ok(entries)
}

fn stream_from_medium(medium: &STGMEDIUM) -> Result<&IStream, String> {
    if medium.tymed != TYMED_ISTREAM.0 as u32 {
        return Err("El STGMEDIUM no contiene un IStream.".to_owned());
    }
    // SAFETY: Para TYMED_ISTREAM la unión contiene `pstm`; `ManuallyDrop<Option<IStream>>` es
    // transparente y se toma prestado sin mover ni liberar la interfaz.
    let option = unsafe { &*std::ptr::addr_of!(medium.u.pstm).cast::<Option<IStream>>() };
    option
        .as_ref()
        .ok_or_else(|| "El STGMEDIUM contiene un IStream nulo.".to_owned())
}

fn read_stream_limited(stream: &IStream, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    let mut buffer = vec![0u8; STREAM_CHUNK_SIZE];
    let chunk_size =
        u32::try_from(STREAM_CHUNK_SIZE).map_err(|_| "Bloque de lectura inválido.".to_owned())?;
    loop {
        let mut read = 0u32;
        // SAFETY: `stream` es una interfaz COM válida y `buffer` es escribible durante la lectura.
        let hr = unsafe {
            stream.Read(
                buffer.as_mut_ptr().cast::<c_void>(),
                chunk_size,
                Some(&mut read),
            )
        };
        hr.ok()
            .map_err(|err| format!("No se pudo leer el flujo del portapapeles: {err}"))?;
        if read == 0 {
            break;
        }
        let read = usize::try_from(read).map_err(|_| "Lectura de flujo inválida.".to_owned())?;
        if read > buffer.len() {
            return Err("El IStream devolvió más bytes que el búfer.".to_owned());
        }
        if output.len().saturating_add(read) > max_bytes {
            return Err("El descriptor del portapapeles excede el tamaño permitido.".to_owned());
        }
        output.extend_from_slice(&buffer[..read]);
    }
    Ok(output)
}

fn medium_bytes(medium: &OwnedStgMedium, max_bytes: usize) -> Result<Vec<u8>, String> {
    let stg = medium.as_ref();
    if stg.tymed == TYMED_HGLOBAL.0 as u32 {
        // SAFETY: El contrato COM garantiza que la unión contiene `hGlobal` para TYMED_HGLOBAL.
        let hglobal = unsafe { stg.u.hGlobal };
        if hglobal.0.is_null() {
            return Err("El dato global del portapapeles es nulo.".to_owned());
        }
        // SAFETY: `hglobal` es un bloque HGLOBAL válido.
        let size = unsafe { GlobalSize(hglobal) };
        if size > max_bytes {
            return Err("El descriptor del portapapeles excede el tamaño permitido.".to_owned());
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let guard = GlobalLockGuard::lock(hglobal)?;
        // SAFETY: `guard` mantiene bloqueado el bloque y `size` bytes son legibles.
        let slice = unsafe { std::slice::from_raw_parts(guard.as_ptr().cast::<u8>(), size) };
        Ok(slice.to_vec())
    } else if stg.tymed == TYMED_ISTREAM.0 as u32 {
        let stream = stream_from_medium(stg)?;
        read_stream_limited(stream, max_bytes)
    } else {
        Err(format!(
            "Tipo de medio del portapapeles no soportado: {}.",
            stg.tymed
        ))
    }
}

fn get_file_group_descriptor_medium(data_object: &IDataObject) -> Result<OwnedStgMedium, String> {
    let format_id = file_group_descriptor_format();
    if format_id == 0 {
        return Err("No se pudo registrar FileGroupDescriptorW.".to_owned());
    }
    let mut formatetc = FORMATETC {
        cfFormat: format_id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: `data_object` es COM válido y `formatetc` vive durante la llamada.
    match unsafe { data_object.GetData(&formatetc) } {
        Ok(medium) => Ok(OwnedStgMedium::new(medium)),
        Err(first_error) => {
            formatetc.tymed = TYMED_ISTREAM.0 as u32;
            // SAFETY: Reintento con el mismo `IDataObject` válido solicitando TYMED_ISTREAM.
            unsafe { data_object.GetData(&formatetc) }
                .map(OwnedStgMedium::new)
                .map_err(|second_error| {
                    format!(
                        "No se pudo leer FileGroupDescriptorW ({first_error}; {second_error})"
                    )
                })
        }
    }
}

fn create_unique_file(destination: &Path) -> Result<(PathBuf, File), String> {
    let mut candidate = destination.to_path_buf();
    for _ in 0..1024 {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                candidate = crate::fs_ops::keep_both_destination(destination, false);
            }
            Err(err) => {
                return Err(format!(
                    "No se pudo crear «{}»: {err}",
                    candidate.display()
                ));
            }
        }
    }
    Err(format!(
        "No se encontró un nombre libre para «{}».",
        destination.display()
    ))
}

fn write_stream_to_file(stream: &IStream, file: &mut File) -> Result<(), String> {
    let mut buffer = vec![0u8; STREAM_CHUNK_SIZE];
    let chunk_size =
        u32::try_from(STREAM_CHUNK_SIZE).map_err(|_| "Bloque de lectura inválido.".to_owned())?;
    loop {
        let mut read = 0u32;
        // SAFETY: `stream` es una interfaz COM válida y `buffer` es escribible durante la lectura.
        let hr = unsafe {
            stream.Read(
                buffer.as_mut_ptr().cast::<c_void>(),
                chunk_size,
                Some(&mut read),
            )
        };
        hr.ok()
            .map_err(|err| format!("Error leyendo IStream: {err}"))?;
        if read == 0 {
            break;
        }
        let read = usize::try_from(read).map_err(|_| "Lectura de flujo inválida.".to_owned())?;
        if read > buffer.len() {
            return Err("El IStream devolvió más bytes que el búfer.".to_owned());
        }
        file.write_all(&buffer[..read])
            .map_err(|err| format!("Error escribiendo archivo: {err}"))?;
    }
    Ok(())
}

fn write_global_to_file(medium: &STGMEDIUM, file: &mut File) -> Result<(), String> {
    // SAFETY: El contrato COM garantiza que la unión contiene `hGlobal` para TYMED_HGLOBAL.
    let hglobal = unsafe { medium.u.hGlobal };
    if hglobal.0.is_null() {
        return Ok(());
    }
    // SAFETY: `hglobal` es un bloque HGLOBAL válido.
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return Ok(());
    }
    let guard = GlobalLockGuard::lock(hglobal)?;
    // SAFETY: `guard` mantiene bloqueado el bloque y `size` bytes son legibles.
    let bytes = unsafe { std::slice::from_raw_parts(guard.as_ptr().cast::<u8>(), size) };
    file.write_all(bytes)
        .map_err(|err| format!("Error escribiendo archivo: {err}"))
}

fn apply_last_write_time(file: &File, value: u64) -> Result<(), String> {
    let filetime = FILETIME {
        dwLowDateTime: (value & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (value >> 32) as u32,
    };
    let handle = HANDLE(file.as_raw_handle());
    // SAFETY: `handle` es un manejo de archivo abierto válido y `filetime` vive en la pila.
    unsafe { SetFileTime(handle, None, None, Some(&raw const filetime)) }
        .map_err(|err| format!("No se pudo aplicar la fecha de modificación: {err}"))
}

fn write_virtual_file_contents(
    data_object: &IDataObject,
    contents_format: u16,
    entry: &VirtualEntry,
    file: &mut File,
) -> Result<(), String> {
    if contents_format == 0 {
        return Err("No se pudo registrar FileContents.".to_owned());
    }
    let formatetc = FORMATETC {
        cfFormat: contents_format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: i32::try_from(entry.index).unwrap_or(i32::MAX),
        tymed: (TYMED_ISTREAM.0 | TYMED_HGLOBAL.0) as u32,
    };
    // SAFETY: `data_object` es COM válido y `formatetc` vive durante toda la llamada.
    let medium = unsafe { data_object.GetData(&formatetc) }
        .map_err(|err| format!("No se pudo leer el contenido de «{}»: {err}", entry.name))?;
    let medium = OwnedStgMedium::new(medium);
    let stg = medium.as_ref();
    if stg.tymed == TYMED_ISTREAM.0 as u32 {
        let stream = stream_from_medium(stg)?;
        write_stream_to_file(stream, file)
            .map_err(|err| format!("No se pudo escribir «{}»: {err}", entry.name))
    } else if stg.tymed == TYMED_HGLOBAL.0 as u32 {
        write_global_to_file(stg, file)
            .map_err(|err| format!("No se pudo escribir «{}»: {err}", entry.name))
    } else {
        Err(format!(
            "Tipo de medio no soportado para «{}»: {}.",
            entry.name, stg.tymed
        ))
    }
}

pub(crate) fn extract_virtual_files_from_data_object(
    data_object: &IDataObject,
    target_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(target_dir).map_err(|err| {
        format!(
            "No se pudo preparar la carpeta destino «{}»: {err}",
            target_dir.display()
        )
    })?;

    let preferred_effect = read_preferred_drop_effect(data_object);

    let descriptor_medium = get_file_group_descriptor_medium(data_object)?;
    let descriptor_bytes = medium_bytes(&descriptor_medium, MAX_DESCRIPTOR_BYTES)?;
    let entries = parse_file_group_descriptor(&descriptor_bytes)?;

    let mut validated = Vec::with_capacity(entries.len());
    for entry in entries {
        let relative = sanitize_virtual_relative_path(&entry.name)?;
        let destination = target_dir.join(&relative);
        if !is_strictly_within(&destination, target_dir) {
            return Err(format!(
                "La ruta virtual «{}» queda fuera de la carpeta destino.",
                entry.name
            ));
        }
        validated.push((entry, destination));
    }

    let contents_format = file_contents_format();
    let mut created = Vec::with_capacity(validated.len());
    for (entry, destination) in validated {
        let is_directory = entry.attributes
            & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY.0
            != 0;
        if is_directory {
            let existed = fs::symlink_metadata(&destination).is_ok();
            fs::create_dir_all(&destination).map_err(|err| {
                format!(
                    "No se pudo crear la carpeta «{}»: {err}",
                    destination.display()
                )
            })?;
            if !existed {
                created.push(destination);
            }
            continue;
        }

        let parent = destination.parent().ok_or_else(|| {
            format!("Ruta virtual sin carpeta padre: «{}».", entry.name)
        })?;
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "No se pudo crear la carpeta padre de «{}»: {err}",
                destination.display()
            )
        })?;

        let (file_path, mut file) = create_unique_file(&destination)?;
        if let Err(error) =
            write_virtual_file_contents(data_object, contents_format, &entry, &mut file)
        {
            drop(file);
            let _ = fs::remove_file(&file_path);
            return Err(error);
        }
        if entry.flags & (FD_WRITESTIME.0 as u32) != 0
            && let Err(error) = apply_last_write_time(&file, entry.last_write_time)
        {
            drop(file);
            let _ = fs::remove_file(&file_path);
            return Err(error);
        }
        drop(file);
        created.push(file_path);
    }

    if (preferred_effect & DROPEFFECT_MOVE) != 0 {
        let _ = set_drop_effect_on_data_object(
            data_object,
            performed_drop_effect_format(),
            DROPEFFECT_MOVE,
        );
        let _ = set_drop_effect_on_data_object(
            data_object,
            paste_succeeded_format(),
            DROPEFFECT_MOVE,
        );
    } else {
        let _ = set_drop_effect_on_data_object(
            data_object,
            performed_drop_effect_format(),
            DROPEFFECT_COPY,
        );
    }

    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::windows::ffi::OsStringExt;
    use std::process::Command;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn reads_move_effect_from_little_endian_bytes() {
        assert!(drop_effect_is_move(&DROPEFFECT_MOVE.to_le_bytes()));
        assert!(!drop_effect_is_move(&DROPEFFECT_COPY.to_le_bytes()));
        assert!(!drop_effect_is_move(&[]));
    }

    #[test]
    fn sanitize_virtual_relative_path_accepts_simple_and_nested_paths() {
        assert_eq!(
            sanitize_virtual_relative_path("foto.png").expect("archivo simple"),
            PathBuf::from("foto.png")
        );
        let normalized = sanitize_virtual_relative_path("sub\\carpeta/archivo.txt")
            .expect("ruta anidada con separadores mixtos");
        let components: Vec<_> = normalized
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect();
        assert_eq!(components, vec!["sub", "carpeta", "archivo.txt"]);
    }

    #[test]
    fn sanitize_virtual_relative_path_rejects_escapes_and_absolute_paths() {
        for invalid in [
            "",
            "..",
            "sub/../../escape.txt",
            r"\abs.txt",
            "/abs.txt",
            r"C:\abs.txt",
            "C:rel.txt",
            r"\\server\share\a.txt",
            "sub//archivo.txt",
            "sub/",
            "archivo\0.txt",
            "CON.txt",
            "sub/..",
        ] {
            assert!(
                sanitize_virtual_relative_path(invalid).is_err(),
                "debió rechazar {invalid:?}"
            );
        }
    }

    #[test]
    fn clipboard_has_pasteable_files_accepts_either_native_file_format() {
        assert!(clipboard_has_pasteable_files(true, true));
        assert!(clipboard_has_pasteable_files(true, false));
        assert!(clipboard_has_pasteable_files(false, true));
        assert!(!clipboard_has_pasteable_files(false, false));
    }

    #[repr(C)]
    struct MockDataObject {
        vtable: *const windows::Win32::System::Com::IDataObject_Vtbl,
        refs: std::sync::atomic::AtomicU32,
        fgdw_format: u16,
        contents_format: u16,
        fgdw: Vec<u8>,
        contents: Vec<Option<Vec<u8>>>,
        preferred_effect: Option<u32>,
        fail_on_stream: bool,
        set_data_error: Option<windows::core::HRESULT>,
        set_data_calls: SetDataCalls,
    }

    impl windows::core::ComObjectInner for MockDataObject {
        type Outer = MockDataObject;

        fn into_object(self) -> windows::core::ComObject<Self> {
            panic!("into_object no se usa en el IDataObject simulado de pruebas")
        }
    }

    impl windows::core::IUnknownImpl for MockDataObject {
        type Impl = MockDataObject;

        fn get_impl(&self) -> &Self::Impl {
            self
        }

        fn get_impl_mut(&mut self) -> &mut Self::Impl {
            self
        }

        fn into_inner(self) -> Self::Impl {
            self
        }

        unsafe fn QueryInterface(
            &self,
            iid: *const windows::core::GUID,
            interface: *mut *mut std::ffi::c_void,
        ) -> windows::core::HRESULT {
            use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, S_OK};
            use windows::core::Interface;
            if iid.is_null() || interface.is_null() {
                return E_POINTER;
            }
            // SAFETY: El contrato COM garantiza que `iid` apunta a un GUID legible y `interface`
            // a un puntero de salida escribible.
            let requested = unsafe { *iid };
            if requested == windows::core::IUnknown::IID
                || requested == windows::Win32::System::Com::IDataObject::IID
            {
                self.refs
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // SAFETY: `interface` es un puntero de salida válido y este objeto sigue vivo por AddRef.
                unsafe {
                    *interface = (self as *const Self).cast_mut().cast::<std::ffi::c_void>();
                }
                S_OK
            } else {
                // SAFETY: `interface` es un puntero de salida válido.
                unsafe {
                    *interface = std::ptr::null_mut();
                }
                E_NOINTERFACE
            }
        }

        fn AddRef(&self) -> u32 {
            self.refs
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .saturating_add(1)
        }

        unsafe fn Release(self_: *mut Self) -> u32 {
            // SAFETY: `self_` procede de un `Box<MockDataObject>` todavía vivo mientras quede una referencia.
            let object = unsafe { &*self_ };
            let previous = object
                .refs
                .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            if previous == 1 {
                // SAFETY: Era la última referencia; se recupera y libera la caja original.
                drop(unsafe { Box::from_raw(self_) });
                0
            } else {
                previous.saturating_sub(1)
            }
        }

        fn is_reference_count_one(&self) -> bool {
            self.refs.load(std::sync::atomic::Ordering::Acquire) == 1
        }

        unsafe fn GetTrustLevel(&self, value: *mut i32) -> windows::core::HRESULT {
            if !value.is_null() {
                // SAFETY: `value` es un puntero de salida válido según el contrato COM.
                unsafe {
                    *value = 0;
                }
            }
            windows::Win32::Foundation::E_NOTIMPL
        }

        fn to_object(&self) -> windows::core::ComObject<Self::Impl> {
            panic!("to_object no se usa en el IDataObject simulado de pruebas")
        }
    }

    impl windows::Win32::System::Com::IDataObject_Impl for MockDataObject {
        fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_NOTIMPL};
            if pformatetcin.is_null() {
                return Err(E_INVALIDARG.into());
            }
            // SAFETY: El contrato COM entrega un puntero válido a FORMATETC durante la llamada.
            let format = unsafe { *pformatetcin };
            if format.cfFormat == self.fgdw_format {
                return stgmedium_from_bytes(&self.fgdw).map_err(|_| E_FAIL.into());
            }
            if format.cfFormat == preferred_drop_effect_format() {
                if let Some(effect) = self.preferred_effect {
                    return stgmedium_from_bytes(&effect.to_le_bytes()).map_err(|_| E_FAIL.into());
                }
                return Err(E_NOTIMPL.into());
            }
            if format.cfFormat == self.contents_format {
                if self.fail_on_stream {
                    return Err(E_FAIL.into());
                }
                let index = usize::try_from(format.lindex).map_err(|_| E_INVALIDARG)?;
                let Some(Some(data)) = self.contents.get(index) else {
                    return Err(E_INVALIDARG.into());
                };
                return stream_medium_from_bytes(data);
            }
            Err(E_NOTIMPL.into())
        }

        fn GetDataHere(
            &self,
            _pformatetc: *const FORMATETC,
            _pmedium: *mut STGMEDIUM,
        ) -> windows::core::Result<()> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }

        fn QueryGetData(&self, _pformatetc: *const FORMATETC) -> windows::core::HRESULT {
            windows::Win32::Foundation::E_NOTIMPL
        }

        fn GetCanonicalFormatEtc(
            &self,
            _pformatectin: *const FORMATETC,
            _pformatectout: *mut FORMATETC,
        ) -> windows::core::HRESULT {
            windows::Win32::Foundation::E_NOTIMPL
        }

        fn SetData(
            &self,
            pformatetc: *const FORMATETC,
            pmedium: *const STGMEDIUM,
            frelease: windows::core::BOOL,
        ) -> windows::core::Result<()> {
            use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
            if let Some(error) = self.set_data_error {
                return Err(error.into());
            }
            if pformatetc.is_null() || pmedium.is_null() {
                return Err(E_INVALIDARG.into());
            }
            // SAFETY: El contrato COM entrega punteros válidos a FORMATETC y STGMEDIUM durante la
            // llamada.
            let (format, medium) = unsafe { (*pformatetc, &*pmedium) };
            if medium.tymed != TYMED_HGLOBAL.0 as u32 {
                return Err(E_INVALIDARG.into());
            }
            // SAFETY: El contrato COM garantiza que la unión contiene `hGlobal` para
            // TYMED_HGLOBAL.
            let hglobal = unsafe { medium.u.hGlobal };
            if hglobal.0.is_null() {
                return Err(E_INVALIDARG.into());
            }
            // SAFETY: `hglobal` es un bloque HGLOBAL válido.
            let size = unsafe { GlobalSize(hglobal) };
            if size < 4 {
                return Err(E_FAIL.into());
            }
            let guard =
                GlobalLockGuard::lock(hglobal).map_err(|_| windows::core::Error::from(E_FAIL))?;
            // SAFETY: `guard` mantiene bloqueado el bloque y `size` bytes son legibles.
            let bytes = unsafe { std::slice::from_raw_parts(guard.as_ptr().cast::<u8>(), size) };
            let Ok(effect_bytes) = <[u8; 4]>::try_from(&bytes[..4]) else {
                return Err(E_FAIL.into());
            };
            let effect = u32::from_le_bytes(effect_bytes);
            drop(guard);
            {
                let mut calls = self
                    .set_data_calls
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                calls.push((format.cfFormat, effect));
            }
            if frelease.0 != 0 {
                // SAFETY: El llamador transfirió la propiedad del STGMEDIUM; el HGLOBAL recibido
                // fue asignado con `GlobalAlloc`.
                unsafe {
                    let _ = windows_sys::Win32::Foundation::GlobalFree(hglobal.0);
                }
            }
            Ok(())
        }

        fn EnumFormatEtc(
            &self,
            _dwdirection: u32,
        ) -> windows::core::Result<windows::Win32::System::Com::IEnumFORMATETC> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }

        fn DAdvise(
            &self,
            _pformatetc: *const FORMATETC,
            _advf: u32,
            _padvsink: windows::core::Ref<windows::Win32::System::Com::IAdviseSink>,
        ) -> windows::core::Result<u32> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }

        fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }

        fn EnumDAdvise(
            &self,
        ) -> windows::core::Result<windows::Win32::System::Com::IEnumSTATDATA> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }
    }

    type SetDataCalls = Arc<Mutex<Vec<(u16, u32)>>>;

    #[derive(Default)]
    struct MockConfig {
        preferred_effect: Option<u32>,
        fail_on_stream: bool,
        set_data_error: Option<windows::core::HRESULT>,
    }

    fn mock_data_object(
        fgdw_format: u16,
        contents_format: u16,
        fgdw: Vec<u8>,
        contents: Vec<Option<Vec<u8>>>,
    ) -> windows::Win32::System::Com::IDataObject {
        mock_data_object_configured(
            fgdw_format,
            contents_format,
            fgdw,
            contents,
            MockConfig::default(),
        )
        .0
    }

    fn mock_data_object_configured(
        fgdw_format: u16,
        contents_format: u16,
        fgdw: Vec<u8>,
        contents: Vec<Option<Vec<u8>>>,
        config: MockConfig,
    ) -> (windows::Win32::System::Com::IDataObject, SetDataCalls) {
        use windows::core::Interface;
        static VTABLE: windows::Win32::System::Com::IDataObject_Vtbl =
            windows::Win32::System::Com::IDataObject_Vtbl::new::<MockDataObject, 0>();
        let set_data_calls = Arc::new(Mutex::new(Vec::new()));
        let object = Box::new(MockDataObject {
            vtable: &raw const VTABLE,
            refs: std::sync::atomic::AtomicU32::new(1),
            fgdw_format,
            contents_format,
            fgdw,
            contents,
            preferred_effect: config.preferred_effect,
            fail_on_stream: config.fail_on_stream,
            set_data_error: config.set_data_error,
            set_data_calls: Arc::clone(&set_data_calls),
        });
        let raw = Box::into_raw(object).cast::<std::ffi::c_void>();
        // SAFETY: `raw` apunta a una estructura COM válida con vtable y una referencia inicial.
        let data_object = unsafe { windows::Win32::System::Com::IDataObject::from_raw(raw) };
        (data_object, set_data_calls)
    }

    fn single_file_mock(
        config: MockConfig,
    ) -> (windows::Win32::System::Com::IDataObject, SetDataCalls) {
        let fgdw = build_file_group_descriptor(&[("archivo.txt", 0, 0, 0)]);
        mock_data_object_configured(
            file_group_descriptor_format(),
            file_contents_format(),
            fgdw,
            vec![Some(b"contenido".to_vec())],
            config,
        )
    }

    fn stream_medium_from_bytes(data: &[u8]) -> windows::core::Result<STGMEDIUM> {
        use windows::Win32::Foundation::{E_FAIL, HGLOBAL};
        use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
        use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET, TYMED_ISTREAM};

        // SAFETY: Un HGLOBAL nulo con `fdeleteonrelease=true` crea un flujo nuevo en memoria compartida.
        let stream: IStream =
            unsafe { CreateStreamOnHGlobal(HGLOBAL(std::ptr::null_mut()), true) }
                .map_err(|_| windows::core::Error::from(E_FAIL))?;
        let len = u32::try_from(data.len()).map_err(|_| windows::core::Error::from(E_FAIL))?;
        // SAFETY: `stream` es válido y `data` apunta a `len` bytes legibles.
        let written = unsafe { stream.Write(data.as_ptr().cast(), len, None) };
        written
            .ok()
            .map_err(|_| windows::core::Error::from(E_FAIL))?;
        // SAFETY: `stream` es válido y se reposiciona al inicio del contenido escrito.
        unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }
            .map_err(|_| windows::core::Error::from(E_FAIL))?;
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: STGMEDIUM_0 {
                pstm: ManuallyDrop::new(Some(stream)),
            },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn build_file_group_descriptor(entries: &[(&str, u32, u32, u64)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for &(name, attributes, flags, last_write) in entries {
            let mut descriptor = vec![0u8; FILEDESCRIPTOR_SIZE];
            descriptor[0..4].copy_from_slice(&flags.to_le_bytes());
            descriptor[36..40].copy_from_slice(&attributes.to_le_bytes());
            descriptor[56..64].copy_from_slice(&last_write.to_le_bytes());
            for (index, unit) in name.encode_utf16().take(259).enumerate() {
                let offset = 72 + index * 2;
                descriptor[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
            }
            bytes.extend_from_slice(&descriptor);
        }
        bytes
    }

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "yex_clipboard_test_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&path).expect("crear temporal");
        path
    }

    #[test]
    fn extracts_virtual_folder_and_streamed_file_from_data_object() {
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        use windows::Win32::UI::Shell::FD_WRITESTIME;

        let root = temp_dir("virtual");
        let content: Vec<u8> = (0..150_000usize)
            .map(|index| ((index * 31 + 7) % 256) as u8)
            .collect();
        let last_write_seconds: u64 = 1_704_164_645;
        let last_write_filetime: u64 = (last_write_seconds + 11_644_473_600) * 10_000_000;
        let fgdw = build_file_group_descriptor(&[
            ("sub", FILE_ATTRIBUTE_DIRECTORY.0, 0, 0),
            (
                r"sub/datos/grande.bin",
                0,
                FD_WRITESTIME.0 as u32,
                last_write_filetime,
            ),
        ]);
        let data_object = mock_data_object(
            file_group_descriptor_format(),
            file_contents_format(),
            fgdw,
            vec![None, Some(content.clone())],
        );

        let extracted = extract_virtual_files_from_data_object(&data_object, &root)
            .expect("extraer archivos virtuales");
        assert_eq!(extracted.len(), 2);
        assert!(extracted.contains(&root.join("sub")));
        assert!(extracted.contains(&root.join("sub/datos/grande.bin")));
        assert!(root.join("sub").is_dir());
        let file = root.join("sub/datos/grande.bin");
        assert_eq!(fs::read(&file).expect("leer archivo extraído"), content);
        let modified = fs::metadata(&file)
            .expect("metadatos")
            .modified()
            .expect("mtime")
            .duration_since(UNIX_EPOCH)
            .expect("época")
            .as_secs();
        assert_eq!(modified, last_write_seconds);

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn virtual_move_records_performed_and_paste_succeeded_after_success() {
        let root = temp_dir("virtual_move");
        let (data_object, set_data_calls) = single_file_mock(MockConfig {
            preferred_effect: Some(DROPEFFECT_MOVE),
            ..MockConfig::default()
        });

        let extracted = extract_virtual_files_from_data_object(&data_object, &root)
            .expect("extraer archivos virtuales en movimiento");
        assert_eq!(extracted, vec![root.join("archivo.txt")]);
        assert_eq!(
            fs::read(root.join("archivo.txt")).expect("leer archivo extraído"),
            b"contenido"
        );
        let calls = set_data_calls
            .lock()
            .expect("candado de llamadas SetData")
            .clone();
        assert_eq!(
            calls,
            vec![
                (performed_drop_effect_format(), DROPEFFECT_MOVE),
                (paste_succeeded_format(), DROPEFFECT_MOVE),
            ]
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn virtual_move_stream_failure_does_not_notify_drop_effect() {
        let root = temp_dir("virtual_move_fail");
        let (data_object, set_data_calls) = single_file_mock(MockConfig {
            preferred_effect: Some(DROPEFFECT_MOVE),
            fail_on_stream: true,
            ..MockConfig::default()
        });

        let result = extract_virtual_files_from_data_object(&data_object, &root);
        assert!(result.is_err());
        let calls = set_data_calls
            .lock()
            .expect("candado de llamadas SetData")
            .clone();
        assert!(calls.is_empty());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn virtual_move_ignores_set_data_not_implemented() {
        use windows::Win32::Foundation::E_NOTIMPL;

        let root = temp_dir("virtual_move_notimpl");
        let (data_object, set_data_calls) = single_file_mock(MockConfig {
            preferred_effect: Some(DROPEFFECT_MOVE),
            set_data_error: Some(E_NOTIMPL),
            ..MockConfig::default()
        });

        let extracted = extract_virtual_files_from_data_object(&data_object, &root)
            .expect("la extracción debe ignorar E_NOTIMPL en SetData");
        assert_eq!(extracted, vec![root.join("archivo.txt")]);
        let calls = set_data_calls
            .lock()
            .expect("candado de llamadas SetData")
            .clone();
        assert!(calls.is_empty());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn optimized_move_notifies_performed_none_and_paste_succeeded_move() {
        let (data_object, set_data_calls) = mock_data_object_configured(
            file_group_descriptor_format(),
            file_contents_format(),
            Vec::new(),
            Vec::new(),
            MockConfig::default(),
        );

        notify_optimized_move_data_object(&data_object);
        let calls = set_data_calls
            .lock()
            .expect("candado de llamadas SetData")
            .clone();
        assert_eq!(
            calls,
            vec![
                (performed_drop_effect_format(), DROPEFFECT_NONE),
                (paste_succeeded_format(), DROPEFFECT_MOVE),
            ]
        );
    }

    fn query_and_get_medium(
        data_object: &IDataObject,
        format_id: u16,
        tymed: u32,
    ) -> Result<OwnedStgMedium, String> {
        let formatetc = FORMATETC {
            cfFormat: format_id,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed,
        };
        // SAFETY: `data_object` es un `IDataObject` COM válido y `formatetc` vive durante la
        // consulta.
        let query = unsafe { data_object.QueryGetData(&formatetc) };
        query.ok().map_err(|err| {
            format!("QueryGetData falló para el formato {format_id} (tymed {tymed}): {err}")
        })?;
        // SAFETY: `data_object` es COM válido y `formatetc` permanece vivo; el medio devuelto se
        // envuelve en `OwnedStgMedium` para liberarlo con `ReleaseStgMedium`.
        let medium = unsafe { data_object.GetData(&formatetc) }.map_err(|err| {
            format!("GetData falló para el formato {format_id} (tymed {tymed}): {err}")
        })?;
        Ok(OwnedStgMedium::new(medium))
    }

    fn hdrop_paths(medium: &STGMEDIUM) -> Result<Vec<PathBuf>, String> {
        use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

        if medium.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err(format!("CF_HDROP no usa TYMED_HGLOBAL: {}.", medium.tymed));
        }
        // SAFETY: El contrato COM garantiza que la unión contiene `hGlobal` para TYMED_HGLOBAL.
        let hglobal = unsafe { medium.u.hGlobal };
        if hglobal.0.is_null() {
            return Err("CF_HDROP contiene un HGLOBAL nulo.".to_owned());
        }
        let hdrop = HDROP(hglobal.0);
        // SAFETY: `hdrop` es un HDROP válido mientras `medium` no se libere y el índice
        // `u32::MAX` solicita únicamente el número de rutas.
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        let mut paths = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for index in 0..count {
            // SAFETY: `hdrop` sigue vivo y `None` consulta la longitud necesaria.
            let length = unsafe { DragQueryFileW(hdrop, index, None) };
            let length = usize::try_from(length)
                .map_err(|_| "Longitud de ruta CF_HDROP inválida.".to_owned())?;
            if length == 0 {
                return Err("CF_HDROP contiene una ruta vacía.".to_owned());
            }
            let mut buffer = vec![0u16; length + 1];
            // SAFETY: `buffer` tiene capacidad para la ruta y su terminador nulo.
            let written = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) };
            let written = usize::try_from(written)
                .map_err(|_| "Longitud escrita CF_HDROP inválida.".to_owned())?;
            if written == 0 || written > length {
                return Err("CF_HDROP devolvió una longitud de ruta incoherente.".to_owned());
            }
            let path = std::ffi::OsString::from_wide(&buffer[..written]);
            paths.push(PathBuf::from(path));
        }
        Ok(paths)
    }

    #[test]
    fn ole_clipboard_ipc_child() {
        let Some(expected_path) = std::env::var_os("YEX_OLE_IPC_EXPECTED_PATH") else {
            return;
        };
        let expected_path = PathBuf::from(expected_path);
        let _ole_guard = OleGuard::new().expect("OleInitialize en el proceso hijo");

        let started = Instant::now();
        let data_object = loop {
            // SAFETY: OLE está inicializado en este hilo STA y `OleGetClipboard` entrega un
            // `IDataObject` propio que se libera al salir del ámbito.
            match unsafe { OleGetClipboard() } {
                Ok(data_object) => break data_object,
                Err(err)
                    if err.code() == windows::Win32::Foundation::CLIPBRD_E_CANT_OPEN
                        && started.elapsed() < Duration::from_millis(100) =>
                {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(err) => panic!("OleGetClipboard en el proceso hijo: {err}"),
            }
        };

        let hdrop_medium = query_and_get_medium(
            &data_object,
            windows::Win32::System::Ole::CF_HDROP.0,
            TYMED_HGLOBAL.0 as u32,
        )
        .expect("QueryGetData/GetData de CF_HDROP");
        let paths: Vec<_> = hdrop_paths(hdrop_medium.as_ref())
            .expect("leer rutas de CF_HDROP")
            .into_iter()
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
            .collect();
        let expected_canonical =
            std::fs::canonicalize(&expected_path).unwrap_or_else(|_| expected_path.clone());
        assert_eq!(
            paths,
            vec![expected_canonical],
            "CF_HDROP debe contener exactamente la ruta esperada"
        );

        let idlist_format = register_clipboard_format("Shell IDList Array");
        assert_ne!(idlist_format, 0, "Shell IDList Array debe registrarse");
        let idlist_medium = query_and_get_medium(
            &data_object,
            idlist_format,
            TYMED_HGLOBAL.0 as u32,
        )
        .or_else(|_| {
            query_and_get_medium(&data_object, idlist_format, TYMED_ISTREAM.0 as u32)
        })
        .expect("QueryGetData/GetData de Shell IDList Array");
        let idlist_bytes = medium_bytes(&idlist_medium, MAX_DESCRIPTOR_BYTES)
            .expect("leer Shell IDList Array");
        assert!(
            !idlist_bytes.is_empty(),
            "Shell IDList Array debe contener datos no vacíos"
        );

        let drop_effect_format = register_clipboard_format(PREFERRED_DROP_EFFECT);
        assert_ne!(drop_effect_format, 0, "Preferred DropEffect debe registrarse");
        let effect_medium = query_and_get_medium(
            &data_object,
            drop_effect_format,
            TYMED_HGLOBAL.0 as u32,
        )
        .expect("QueryGetData/GetData de Preferred DropEffect");
        let effect_bytes =
            medium_bytes(&effect_medium, 16).expect("leer Preferred DropEffect");
        assert_eq!(
            effect_bytes.len(),
            4,
            "Preferred DropEffect debe tener exactamente 4 bytes"
        );
        let effect = u32::from_le_bytes(
            effect_bytes
                .as_slice()
                .try_into()
                .expect("Preferred DropEffect de 4 bytes"),
        );
        assert_eq!(
            effect, DROPEFFECT_COPY,
            "Preferred DropEffect debe ser DROPEFFECT_COPY"
        );

        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!("OLE cross-process read elapsed: {elapsed_ms:.2} ms");
        assert!(
            elapsed_ms < 150.0,
            "lectura OLE entre procesos demasiado lenta: {elapsed_ms:.2} ms"
        );
    }

    #[test]
    fn ole_clipboard_cross_process_ipc_reads_under_150ms() {
        struct ClipboardTestCleanup {
            file: PathBuf,
            sequence: Option<u32>,
        }

        impl Drop for ClipboardTestCleanup {
            fn drop(&mut self) {
                if let Some(sequence) = self.sequence.take() {
                    let _ = dispatch_command(WorkerCommand::ClearIfSequence { sequence });
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while is_file_list_available() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                let _ = fs::remove_file(&self.file);
            }
        }

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let temp_file = std::env::temp_dir().join(format!(
            "yex_ole_ipc_{}_{}.txt",
            std::process::id(),
            stamp
        ));
        fs::write(&temp_file, b"contenido OLE entre procesos").expect("crear archivo temporal");
        let mut cleanup = ClipboardTestCleanup {
            file: temp_file.clone(),
            sequence: None,
        };

        let (reply_tx, reply_rx) = mpsc::channel();
        assert!(
            dispatch_command(WorkerCommand::SetFiles {
                paths: vec![temp_file.clone()],
                move_effect: false,
                reply: reply_tx,
            }),
            "no se pudo despachar SetFiles al hilo STA"
        );
        let reply = reply_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el hilo STA no respondió a SetFiles");
        reply.expect("SetFiles OLE falló");
        cleanup.sequence = Some(clipboard_sequence());

        let exe = std::env::current_exe().expect("current_exe");
        let output = Command::new(exe)
            .args([
                "--exact",
                "native_clipboard::tests::ole_clipboard_ipc_child",
                "--nocapture",
            ])
            .env("YEX_OLE_IPC_EXPECTED_PATH", &temp_file)
            .output()
            .expect("lanzar el proceso hijo de lectura OLE");
        if !output.status.success() {
            eprintln!(
                "stdout del hijo: {}",
                String::from_utf8_lossy(&output.stdout)
            );
            eprintln!(
                "stderr del hijo: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert!(
            output.status.success(),
            "el proceso hijo de lectura OLE falló: {}",
            output.status
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("OLE cross-process read elapsed:"),
            "stdout del hijo sin medición OLE: {stdout}"
        );
        println!("{}", stdout.trim());
    }
}
