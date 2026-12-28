//! Diálogos e invocación nativa del Explorador de Windows.

use std::path::{Path, PathBuf};

const MAX_STANDARD_PATH: usize = 260;

/// Normaliza rutas con prefijo extendido (`\\?\` y `\\?\UNC\`) a formato estándar
/// de Windows cuando su longitud es inferior a `MAX_PATH` (260 unidades UTF-16).
///
/// Pasar rutas `\\?\` directamente al Shell puede provocar falsos avisos de
/// seguridad ("¿Este archivo procede de una fuente de confianza?").
pub fn normalize_shell_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };

    let candidate = if rest.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\")) {
        format!(r"\\{}", &rest[4..])
    } else if matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
        rest.to_owned()
    } else {
        return path.to_path_buf();
    };

    if candidate.encode_utf16().count() < MAX_STANDARD_PATH {
        PathBuf::from(candidate)
    } else {
        path.to_path_buf()
    }
}

/// Abre un archivo con el verbo predeterminado del Shell de Windows sin provocar
/// falsas advertencias de seguridad.
#[cfg(windows)]
pub fn open_path_native(path: &Path) -> Result<(), String> {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::SHParseDisplayName;
    use windows::core::PCWSTR;
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_ASYNCOK, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let normalized = normalize_shell_path(path);
    let wide_path = to_wide(&normalized);
    let parent_wide = normalized
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(to_wide);
    let dir_ptr = parent_wide
        .as_ref()
        .map_or(std::ptr::null(), |buf| buf.as_ptr());

    // SAFETY: Inicialización COM estándar para el hilo actual; `ComGuard` garantiza `CoUninitialize`.
    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    let mut pidl = std::ptr::null_mut();
    // SAFETY: `wide_path` es UTF-16 terminado en nulo y `pidl` es un puntero de salida válido.
    let pidl_ok =
        unsafe { SHParseDisplayName(PCWSTR(wide_path.as_ptr()), None, &mut pidl, 0, None) }.is_ok()
            && !pidl.is_null();

    if pidl_ok {
        let _pidl_guard = CoTaskMemGuard(pidl.cast::<c_void>());
        let mut info = SHELLEXECUTEINFOW {
            cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
            fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_ASYNCOK,
            lpIDList: pidl.cast::<c_void>(),
            lpDirectory: dir_ptr,
            nShow: 1, // SW_SHOWNORMAL
            ..SHELLEXECUTEINFOW::default()
        };

        // SAFETY: Todos los punteros en `info` (`pidl` y `parent_wide`) viven durante la llamada.
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok != 0 {
            return Ok(());
        }
    }

    // Reintenta con la ruta estándar si el Shell no acepta el PIDL.
    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_ASYNCOK,
        lpFile: wide_path.as_ptr(),
        lpDirectory: dir_ptr,
        nShow: 1, // SW_SHOWNORMAL
        ..SHELLEXECUTEINFOW::default()
    };

    // SAFETY: `wide_path` y `parent_wide` son cadenas UTF-16 terminadas en nulo válidas durante la llamada.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!(
            "No se pudo abrir «{}»: {}",
            normalized.display(),
            std::io::Error::last_os_error()
        ))
    }
}

#[cfg(not(windows))]
pub fn open_path_native(path: &Path) -> Result<(), String> {
    let normalized = normalize_shell_path(path);
    open::that(&normalized)
        .map_err(|err| format!("No se pudo abrir «{}»: {err}", normalized.display()))
}

/// Abre el diálogo nativo de propiedades de Windows para un archivo, carpeta o
/// raíz de unidad.
#[cfg(windows)]
pub fn show_properties(path: &Path) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let normalized = normalize_shell_path(path);
    let verb = to_wide("properties");
    let file = to_wide(&normalized);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_INVOKEIDLIST,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        nShow: 1, // SW_SHOWNORMAL
        ..SHELLEXECUTEINFOW::default()
    };

    // SAFETY: `verb` y `file` son cadenas UTF-16 terminadas en nulo que viven durante `ShellExecuteExW`.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!(
            "No se pudo abrir el diálogo de propiedades de Windows: {}",
            std::io::Error::last_os_error()
        ))
    }
}

/// Abre el diálogo nativo de propiedades para uno o varios elementos.
#[cfg(windows)]
pub fn show_properties_many(paths: &[PathBuf]) -> Result<(), String> {
    match paths {
        [] => Err("No hay elementos seleccionados.".to_owned()),
        [path] => show_properties(path),
        _ => show_multi_properties(paths),
    }
}

#[cfg(not(windows))]
pub fn show_properties_many(_paths: &[PathBuf]) -> Result<(), String> {
    Err("Las propiedades de Windows solo están disponibles en Windows.".to_owned())
}

#[cfg(windows)]
fn common_parent(paths: &[PathBuf]) -> Option<PathBuf> {
    let first = paths.first()?.parent()?;
    if first.as_os_str().is_empty() {
        return None;
    }
    if paths
        .iter()
        .all(|path| path.parent().is_some_and(|parent| crate::util::same_path(parent, first)))
    {
        Some(first.to_path_buf())
    } else {
        None
    }
}

#[cfg(windows)]
fn show_multi_properties(paths: &[PathBuf]) -> Result<(), String> {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, IDataObject,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, ILFindLastID, SHCreateDataObject, SHCreateShellItemArrayFromIDLists,
        SHMultiFileProperties, SHParseDisplayName,
    };
    use windows::core::PCWSTR;

    let normalized: Vec<PathBuf> = paths.iter().map(|p| normalize_shell_path(p)).collect();

    // SAFETY: Inicialización COM para el hilo actual; liberada automáticamente por `ComGuard`.
    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    let mut owned_pidls: Vec<CoTaskMemGuard> = Vec::with_capacity(normalized.len() + 1);
    // Camino preferente: carpeta padre común + PIDLs hijos con SHCreateDataObject.
    if let Some(parent) = common_parent(&normalized) {
        let parent_wide = to_wide(&parent);
        let mut parent_pidl = std::ptr::null_mut();
        // SAFETY: `parent_wide` es UTF-16 terminado en nulo y `parent_pidl` es un puntero de salida válido.
        if unsafe {
            SHParseDisplayName(PCWSTR(parent_wide.as_ptr()), None, &mut parent_pidl, 0, None)
        }
        .is_ok()
            && !parent_pidl.is_null()
        {
            owned_pidls.push(CoTaskMemGuard(parent_pidl.cast::<c_void>()));
            let mut child_pidls: Vec<*const ITEMIDLIST> = Vec::with_capacity(normalized.len());
            let mut all_ok = true;
            for path in &normalized {
                let wide = to_wide(path);
                let mut full_pidl = std::ptr::null_mut();
                // SAFETY: `wide` es UTF-16 terminado en nulo y `full_pidl` es un puntero de salida válido.
                if unsafe {
                    SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut full_pidl, 0, None)
                }
                .is_ok()
                    && !full_pidl.is_null()
                {
                    owned_pidls.push(CoTaskMemGuard(full_pidl.cast::<c_void>()));
                    // SAFETY: `full_pidl` fue devuelto por `SHParseDisplayName` y sigue vivo en `owned_pidls`.
                    let child = unsafe { ILFindLastID(full_pidl as *const ITEMIDLIST) };
                    child_pidls.push(child as *const ITEMIDLIST);
                } else {
                    all_ok = false;
                    break;
                }
            }
            if all_ok
                // SAFETY: `parent_pidl` y cada elemento de `child_pidls` siguen vivos en `owned_pidls`.
                && let Ok(data_object) = unsafe {
                    SHCreateDataObject::<_, IDataObject>(
                        Some(parent_pidl as *const ITEMIDLIST),
                        Some(&child_pidls),
                        None,
                    )
                }
            {
                // SAFETY: `data_object` es un objeto COM `IDataObject` válido con COM inicializado.
                return unsafe { SHMultiFileProperties(&data_object, 0) }
                    .map_err(|err| format!("No se pudo abrir Propiedades: {err}"));
            }
        }
    }

    // Respaldo para elementos en carpetas distintas (p. ej. resultados de búsqueda).
    let mut full_pidls: Vec<*const ITEMIDLIST> = Vec::with_capacity(normalized.len());
    for path in &normalized {
        let wide = to_wide(path);
        let mut pidl = std::ptr::null_mut();
        // SAFETY: `wide` es UTF-16 terminado en nulo y `pidl` es un puntero de salida válido.
        unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None) }
            .map_err(|err| format!("No se pudo preparar «{}»: {err}", path.display()))?;
        owned_pidls.push(CoTaskMemGuard(pidl.cast::<c_void>()));
        full_pidls.push(pidl as *const ITEMIDLIST);
    }

    // SAFETY: Todos los punteros de `full_pidls` siguen vivos en `owned_pidls`.
    let array = unsafe { SHCreateShellItemArrayFromIDLists(&full_pidls) }
        .map_err(|err| format!("No se pudo agrupar la selección: {err}"))?;
    // SAFETY: `array` es un `IShellItemArray` COM válido.
    let data_object: IDataObject = unsafe { array.BindToHandler(None, &BHID_DataObject) }
        .map_err(|err| format!("No se pudo preparar la selección: {err}"))?;
    // SAFETY: `data_object` es un `IDataObject` COM válido.
    unsafe { SHMultiFileProperties(&data_object, 0) }
        .map_err(|err| format!("No se pudo abrir Propiedades: {err}"))
}

#[cfg(windows)]
struct ComGuard {
    should_uninitialize: bool,
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Empareja la llamada exitosa a `CoInitializeEx` en el mismo hilo.
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
struct CoTaskMemGuard(*mut std::ffi::c_void);

#[cfg(windows)]
impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: El puntero fue asignado por el Shell/COM y es propiedad exclusiva de esta guarda.
            unsafe {
                windows::Win32::System::Com::CoTaskMemFree(Some(self.0.cast_const()));
            }
        }
    }
}

#[cfg(windows)]
fn to_wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    value
        .as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn known_folder_path(id: &windows::core::GUID) -> Option<PathBuf> {
    use std::ffi::c_void;
    use windows::Win32::UI::Shell::{KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};

    // SAFETY: `id` apunta a un GUID de carpeta conocida estático y válido durante la llamada;
    // `KF_FLAG_DONT_VERIFY` evita consultar el disco (y despertar unidades dormidas).
    // El `PWSTR` devuelto es propiedad del llamador y se libera con `CoTaskMemGuard`.
    let pwstr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None) }.ok()?;
    let _guard = CoTaskMemGuard(pwstr.0.cast::<c_void>());
    // SAFETY: `pwstr` es una cadena UTF-16 terminada en nulo válida mientras vive `_guard`.
    let text = unsafe { pwstr.to_string() }.ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

#[cfg(windows)]
pub(crate) fn known_home_dir() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Profile)
}

#[cfg(not(windows))]
pub(crate) fn known_home_dir() -> Option<PathBuf> {
    dirs::home_dir()
}

#[cfg(windows)]
pub(crate) fn known_desktop_dir() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Desktop)
}

#[cfg(not(windows))]
pub(crate) fn known_desktop_dir() -> Option<PathBuf> {
    dirs::desktop_dir()
}

#[cfg(windows)]
pub(crate) fn known_downloads_dir() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Downloads)
}

#[cfg(not(windows))]
pub(crate) fn known_downloads_dir() -> Option<PathBuf> {
    dirs::download_dir()
}

#[cfg(windows)]
pub(crate) fn known_documents_dir() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Documents)
}

#[cfg(not(windows))]
pub(crate) fn known_documents_dir() -> Option<PathBuf> {
    dirs::document_dir()
}

#[cfg(windows)]
pub(crate) fn known_pictures_dir() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Pictures)
}

#[cfg(not(windows))]
pub(crate) fn known_pictures_dir() -> Option<PathBuf> {
    dirs::picture_dir()
}

#[cfg(windows)]
pub(crate) fn known_music_dir() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Music)
}

#[cfg(not(windows))]
pub(crate) fn known_music_dir() -> Option<PathBuf> {
    dirs::audio_dir()
}

#[cfg(windows)]
pub(crate) fn known_videos_dir() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Videos)
}

#[cfg(not(windows))]
pub(crate) fn known_videos_dir() -> Option<PathBuf> {
    dirs::video_dir()
}

/// Carpetas estándar del usuario que ya se muestran en la sección
/// *ACCESOS RÁPIDOS* y no deben duplicarse dentro de *FIJADOS*.
pub fn standard_quick_access_dirs() -> Vec<PathBuf> {
    [
        known_desktop_dir(),
        known_downloads_dir(),
        known_documents_dir(),
        known_pictures_dir(),
        known_music_dir(),
        known_videos_dir(),
    ]
    .into_iter()
    .flatten()
    .filter(|path| !path.as_os_str().is_empty())
    .collect()
}

/// Filtra y normaliza candidatos de Acceso rápido sin consultar el disco en
/// unidades dormidas o remotas. Las rutas en esas unidades se conservan tal
/// cual para no despertar HDDs ni bloquearse esperando a SMB.
pub(crate) fn filter_windows_quick_access_pins_with<F, V>(
    candidates: Vec<PathBuf>,
    is_sleeping_or_remote: F,
    mut verify_is_dir: V,
) -> Vec<PathBuf>
where
    F: Fn(&Path) -> bool,
    V: FnMut(&Path) -> bool,
{
    let mut seen = std::collections::HashSet::new();
    let mut paths = Vec::new();
    for candidate in candidates {
        let path = normalize_shell_path(&candidate);
        if path.as_os_str().is_empty() {
            continue;
        }
        let key = crate::util::path_key(&path).to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        if is_sleeping_or_remote(&path) || verify_is_dir(&path) {
            paths.push(path);
        }
    }
    paths
}

/// Fusiona en `existing` las carpetas fijadas detectadas en Windows Explorer,
/// excluyendo carpetas estándar y evitando duplicados sin distinguir mayúsculas.
pub fn merge_windows_pins(
    existing: &mut Vec<PathBuf>,
    discovered: Vec<PathBuf>,
    excluded_standard_dirs: &[PathBuf],
) -> usize {
    let before = existing.len();
    for path in discovered {
        if path.as_os_str().is_empty() {
            continue;
        }
        if excluded_standard_dirs
            .iter()
            .any(|std_dir| crate::util::same_path(std_dir, &path))
        {
            continue;
        }
        if existing
            .iter()
            .any(|pinned| crate::util::same_path(pinned, &path))
        {
            continue;
        }
        existing.push(path);
    }
    existing.len() - before
}

/// Consulta la carpeta virtual de Acceso rápido de Windows (`shell:::{679f85cb-...}`)
/// mediante Shell COM y devuelve únicamente las carpetas fijadas por el usuario.
#[cfg(windows)]
pub fn query_windows_quick_access_pins() -> Result<Vec<PathBuf>, String> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2, SHCreateItemFromParsingName,
        SIGDN_FILESYSPATH,
    };
    use windows::core::{Interface, w};

    let _trace = crate::app::StartupSpan::start(
        "query_windows_quick_access_pins",
        "shell::QuickAccess",
    );

    // SAFETY: Inicialización COM estándar para el hilo actual; liberada por `ComGuard`.
    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    let mut pkey_is_pinned = PROPERTYKEY::default();
    // SAFETY: `w!(...)` produce un literal UTF-16 estático terminado en nulo y `pkey_is_pinned` es escribible.
    unsafe { PSGetPropertyKeyFromName(w!("System.Home.IsPinned"), &mut pkey_is_pinned) }
        .map_err(|err| format!("No se pudo resolver System.Home.IsPinned: {err}"))?;

    // SAFETY: `w!(...)` es una cadena estática UTF-16 válida y COM está inicializado.
    let quick_access: IShellItem = unsafe {
        SHCreateItemFromParsingName(
            w!(r"shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"),
            None,
        )
    }
    .map_err(|err| format!("No se pudo abrir Acceso rápido de Windows: {err}"))?;

    // SAFETY: `quick_access` es un `IShellItem` COM válido.
    let enumerator: IEnumShellItems = unsafe { quick_access.BindToHandler(None, &BHID_EnumItems) }
        .map_err(|err| format!("No se pudo enumerar Acceso rápido de Windows: {err}"))?;

    let mut candidates = Vec::new();
    let mut batch: [Option<IShellItem>; 16] = Default::default();

    loop {
        let mut fetched = 0u32;
        // SAFETY: `batch` y `fetched` son buffers válidos en pila durante `Next`.
        let hr = unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) };
        if hr.is_err() || fetched == 0 {
            break;
        }
        for slot in batch.iter_mut().take(fetched as usize) {
            let Some(item) = slot.take() else {
                continue;
            };
            let is_pinned = item
                .cast::<IShellItem2>()
                .ok()
                // SAFETY: `item2` es una interfaz COM válida y `pkey_is_pinned` está inicializada.
                .and_then(|item2| unsafe { item2.GetBool(&pkey_is_pinned) }.ok())
                .is_some_and(|flag| flag.as_bool());
            if !is_pinned {
                continue;
            }
            // SAFETY: `item` es un `IShellItem` COM válido; la cadena resultante se libera con `CoTaskMemGuard`.
            let Ok(pwstr) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
                continue;
            };
            let _pwstr_guard = CoTaskMemGuard(pwstr.0.cast::<c_void>());
            // SAFETY: `pwstr` es una cadena UTF-16 terminada en nulo válida mientras `_pwstr_guard` viva.
            let raw = unsafe { pwstr.to_string() }.unwrap_or_default();
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            candidates.push(PathBuf::from(trimmed));
        }
    }

    Ok(filter_windows_quick_access_pins_with(
        candidates,
        crate::fs_ops::is_path_on_sleeping_or_remote_drive,
        |path| path.is_dir(),
    ))
}

#[cfg(not(windows))]
pub fn query_windows_quick_access_pins() -> Result<Vec<PathBuf>, String> {
    Ok(Vec::new())
}

/// Lanza en un hilo worker la sincronización *best-effort* de fijar/desfijar una
/// carpeta en el Acceso rápido de Windows Explorer (`pintohome` / `unpinfromhome`).
pub fn spawn_sync_windows_pin(path: PathBuf, pin: bool) {
    std::thread::Builder::new()
        .name("yex-pin-sync".to_owned())
        .spawn(move || {
            if let Err(err) = sync_windows_quick_access_pin(&path, pin) {
                eprintln!(
                    "yex: no se pudo {} «{}» en Acceso rápido de Windows: {err}",
                    if pin { "fijar" } else { "desfijar" },
                    path.display()
                );
            }
        })
        .ok();
}

#[cfg(windows)]
fn sync_windows_quick_access_pin(path: &Path, pin: bool) -> Result<(), String> {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName,
        SHGetIDListFromObject, SIGDN_FILESYSPATH,
    };
    use windows::core::w;
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let normalized = normalize_shell_path(path);
    let verb_name = if pin { "pintohome" } else { "unpinfromhome" };
    let verb = to_wide(verb_name);

    // SAFETY: Inicialización COM estándar para el hilo actual; liberada por `ComGuard`.
    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    // Para desfijar, Windows registra el verbo `unpinfromhome` sobre el elemento
    // dentro de la carpeta virtual de Acceso rápido.
    if !pin
        // SAFETY: `w!(...)` es una cadena estática UTF-16 válida y COM está inicializado.
        && let Ok(quick_access) = unsafe {
            SHCreateItemFromParsingName::<_, _, IShellItem>(
                w!(r"shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"),
                None,
            )
        }
        && let Ok(enumerator) = {
            // SAFETY: `quick_access` es un `IShellItem` COM válido.
            unsafe { quick_access.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) }
        }
    {
        let mut batch: [Option<IShellItem>; 16] = Default::default();
        'search: loop {
            let mut fetched = 0u32;
            // SAFETY: `batch` y `fetched` son buffers válidos en pila durante `Next`.
            if unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) }.is_err() || fetched == 0 {
                break;
            }
            for slot in batch.iter_mut().take(fetched as usize) {
                let Some(item) = slot.take() else {
                    continue;
                };
                // SAFETY: `item` es un `IShellItem` COM válido.
                let Ok(pwstr) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
                    continue;
                };
                let _pwstr_guard = CoTaskMemGuard(pwstr.0.cast::<c_void>());
                // SAFETY: `pwstr` es UTF-16 terminado en nulo válido mientras `_pwstr_guard` viva.
                let raw = unsafe { pwstr.to_string() }.unwrap_or_default();
                let candidate = normalize_shell_path(Path::new(raw.trim()));
                if !crate::util::same_path(&candidate, &normalized) {
                    continue;
                }
                // SAFETY: `item` es un objeto COM válido que soporta `IPersistIDList`.
                if let Ok(pidl) = unsafe { SHGetIDListFromObject(&item) }
                    && !pidl.is_null()
                {
                    let _pidl_guard = CoTaskMemGuard(pidl.cast::<c_void>());
                    let mut info = SHELLEXECUTEINFOW {
                        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>())
                            .unwrap_or(0),
                        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI,
                        lpIDList: pidl.cast::<c_void>(),
                        lpVerb: verb.as_ptr(),
                        nShow: 0, // SW_HIDE
                        ..SHELLEXECUTEINFOW::default()
                    };
                    // SAFETY: `pidl` y `verb` permanecen válidos durante `ShellExecuteExW`.
                    let ok = unsafe { ShellExecuteExW(&mut info) };
                    if ok != 0 {
                        return Ok(());
                    }
                }
                break 'search;
            }
        }
    }

    let file = to_wide(&normalized);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        nShow: 0, // SW_HIDE
        ..SHELLEXECUTEINFOW::default()
    };

    // SAFETY: `verb` y `file` son cadenas UTF-16 terminadas en nulo válidas durante la llamada.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecuteExW({verb_name}) falló: {}",
            std::io::Error::last_os_error()
        ))
    }
}

#[cfg(not(windows))]
fn sync_windows_quick_access_pin(_path: &Path, _pin: bool) -> Result<(), String> {
    Ok(())
}

/// Lanza un ejecutable con elevación UAC (`runas`) mediante `ShellExecuteExW`.
/// Debe invocarse siempre desde un hilo worker.
#[cfg(windows)]
pub fn launch_elevated(exe: &Path, parameters: &str, working_dir: &Path) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_ASYNCOK, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let verb = to_wide("runas");
    let file = to_wide(normalize_shell_path(exe));
    let params = to_wide(parameters);
    let dir = to_wide(normalize_shell_path(working_dir));

    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_ASYNCOK,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: dir.as_ptr(),
        nShow: 1, // SW_SHOWNORMAL
        ..SHELLEXECUTEINFOW::default()
    };

    // SAFETY: `verb`, `file`, `params` y `dir` son buffers UTF-16 terminados en nulo vivos durante `ShellExecuteExW`.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!(
            "No se pudo completar la elevación UAC: {}",
            std::io::Error::last_os_error()
        ))
    }
}

#[cfg(not(windows))]
pub fn launch_elevated(_exe: &Path, _parameters: &str, _working_dir: &Path) -> Result<(), String> {
    Err("La elevación UAC solo está disponible en Windows.".to_owned())
}

/// Resuelve el ejecutable del Explorador de Windows sin depender de `PATH` ni del
/// explorador predeterminado del usuario (evita bucles si `yex` ocupa ese rol).
fn resolve_windows_explorer_exe() -> PathBuf {
    let system_root = std::env::var_os("SystemRoot")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("WINDIR").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    system_root.join("explorer.exe")
}

/// Construye la línea de comandos de `explorer.exe` citando la ruta normalizada.
fn build_explorer_command_line(explorer_exe: &Path, path: &Path, select: bool) -> String {
    let normalized = normalize_shell_path(path);
    if select {
        format!(
            "\"{}\" /select,\"{}\"",
            explorer_exe.display(),
            normalized.display()
        )
    } else {
        format!(
            "\"{}\" \"{}\"",
            explorer_exe.display(),
            normalized.display()
        )
    }
}

/// Abre una carpeta en el Explorador de Windows o selecciona un archivo concreto
/// mediante `explorer.exe /select,<ruta>` sin mostrar el cursor de carga
/// (`STARTF_FORCEOFFFEEDBACK`).
#[cfg(windows)]
pub fn open_in_windows_explorer(path: &Path, select: bool) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{
        CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTF_FORCEOFFFEEDBACK,
        STARTUPINFOW,
    };
    use windows::core::{PCWSTR, PWSTR};

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` es un handle válido devuelto por `CreateProcessW` y propiedad
                // exclusiva de esta guarda.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    let explorer_exe = resolve_windows_explorer_exe();
    let explorer_wide = to_wide(&explorer_exe);
    let command_line = build_explorer_command_line(&explorer_exe, path, select);
    let mut command_line_wide = to_wide(command_line);
    let startup_info = STARTUPINFOW {
        cb: u32::try_from(std::mem::size_of::<STARTUPINFOW>()).unwrap_or(0),
        dwFlags: STARTF_FORCEOFFFEEDBACK,
        ..Default::default()
    };
    let mut process_info = PROCESS_INFORMATION::default();

    // SAFETY: `explorer_wide` es UTF-16 terminado en nulo; `command_line_wide` es un búfer
    // mutable UTF-16 terminado en nulo que vive durante la llamada; `startup_info` tiene `cb`
    // correcto y `process_info` es un puntero de salida válido.
    let created = unsafe {
        CreateProcessW(
            PCWSTR(explorer_wide.as_ptr()),
            Some(PWSTR(command_line_wide.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &startup_info,
            &mut process_info,
        )
    };
    if let Err(err) = created {
        return Err(format!(
            "No se pudo abrir el Explorador de Windows: {err} ({})",
            std::io::Error::last_os_error()
        ));
    }

    let _process_guard = OwnedHandle(process_info.hProcess);
    let _thread_guard = OwnedHandle(process_info.hThread);
    Ok(())
}

#[cfg(not(windows))]
pub fn open_in_windows_explorer(path: &Path, select: bool) -> Result<(), String> {
    let normalized = normalize_shell_path(path);
    let mut command = std::process::Command::new("explorer.exe");
    if select {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(normalized.as_os_str());
        command.arg(arg);
    } else {
        command.arg(&normalized);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("No se pudo abrir el Explorador de Windows: {err}"))
}

/// Abre el selector nativo de archivos de Windows (`IFileOpenDialog`) filtrado a
/// ejecutables (`*.exe;*.cmd;*.bat`) y todos los archivos. Debe ejecutarse en un hilo worker.
#[cfg(windows)]
pub fn pick_executable_file(title: &str) -> Option<PathBuf> {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog,
        SIGDN_FILESYSPATH,
    };
    use windows::core::PCWSTR;

    // SAFETY: Inicialización COM STA para el hilo worker; liberada por `ComGuard`.
    let initialized =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    // SAFETY: COM está inicializado en este hilo y `FileOpenDialog` es un CLSID estándar de Windows.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;

    let title_wide = to_wide(title);
    let exe_name = to_wide("Ejecutables (*.exe;*.cmd;*.bat)");
    let exe_spec = to_wide("*.exe;*.cmd;*.bat");
    let all_name = to_wide("Todos los archivos (*.*)");
    let all_spec = to_wide("*.*");
    let filters = [
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(exe_name.as_ptr()),
            pszSpec: PCWSTR(exe_spec.as_ptr()),
        },
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(all_name.as_ptr()),
            pszSpec: PCWSTR(all_spec.as_ptr()),
        },
    ];

    // SAFETY: Todos los punteros de `title_wide` y `filters` viven durante las llamadas COM.
    unsafe {
        let _ = dialog.SetTitle(PCWSTR(title_wide.as_ptr()));
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);
        if let Ok(options) = dialog.GetOptions() {
            let _ = dialog.SetOptions(
                options | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM,
            );
        }
        dialog.Show(None).ok()?;
    }

    // SAFETY: `dialog.Show` devolvió `S_OK`, por lo que `GetResult` entrega el `IShellItem` seleccionado.
    let item = unsafe { dialog.GetResult() }.ok()?;
    // SAFETY: `item` es un `IShellItem` válido; `pwstr` se libera con `CoTaskMemGuard`.
    let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    let _pwstr_guard = CoTaskMemGuard(pwstr.0.cast::<c_void>());
    // SAFETY: `pwstr` es UTF-16 terminado en nulo válido mientras `_pwstr_guard` viva.
    let text = unsafe { pwstr.to_string() }.ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| normalize_shell_path(Path::new(trimmed)))
}

#[cfg(not(windows))]
pub fn pick_executable_file(_title: &str) -> Option<PathBuf> {
    None
}

/// Invoca un verbo del menú contextual de Google Drive for Desktop sobre `path`
/// mediante Shell COM (`IContextMenu`). Debe ejecutarse en un hilo worker.
#[cfg(windows)]
pub fn invoke_google_drive_context_action(path: &Path, copy_link: bool) -> Result<(), String> {
    use std::ffi::c_void;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        CMF_NORMAL, CMINVOKECOMMANDINFO, IContextMenu, IShellFolder, SHBindToParent,
        SHParseDisplayName,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemID, GetMenuStringW, GetSubMenu,
        HMENU, MF_BYPOSITION, SW_SHOWNORMAL,
    };
    use windows::core::{PCSTR, PCWSTR};

    struct HMenuGuard(HMENU);
    impl Drop for HMenuGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` fue creado por `CreatePopupMenu` y pertenece en exclusiva a esta guarda.
                unsafe {
                    let _ = DestroyMenu(self.0);
                }
            }
        }
    }

    fn find_drive_menu_command(menu: HMENU, id_first: u32, copy_link: bool) -> Option<u32> {
        // SAFETY: `menu` es un `HMENU` válido creado por `CreatePopupMenu` o devuelto por `GetSubMenu`.
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        if count <= 0 {
            return None;
        }
        for pos in 0..count {
            let mut buf = [0u16; 256];
            // SAFETY: `buf` es un buffer escribible en pila de 256 elementos UTF-16.
            let len = unsafe { GetMenuStringW(menu, pos as u32, Some(&mut buf), MF_BYPOSITION) };
            let label = if len > 0 {
                String::from_utf16_lossy(&buf[..len as usize])
                    .replace('&', "")
                    .to_lowercase()
            } else {
                String::new()
            };

            // SAFETY: Consulta segura de submenú en la posición `pos`.
            let sub = unsafe { GetSubMenu(menu, pos) };
            if !sub.is_invalid() {
                if let Some(found) = find_drive_menu_command(sub, id_first, copy_link) {
                    return Some(found);
                }
                continue;
            }

            let matches = if copy_link {
                (label.contains("link") || label.contains("enlace") || label.contains("lien"))
                    && (label.contains("copy")
                        || label.contains("copiar")
                        || label.contains("copier")
                        || label.contains("kopieren")
                        || label.contains("copia"))
            } else {
                (label.contains("google drive") || label.contains("drive"))
                    && (label.contains("open")
                        || label.contains("abrir")
                        || label.contains("ouvrir")
                        || label.contains("öffnen")
                        || label.contains("apri"))
            };
            if matches {
                // SAFETY: `pos` está dentro de `0..count`.
                let id = unsafe { GetMenuItemID(menu, pos) };
                if id != u32::MAX && id >= id_first {
                    return Some(id - id_first);
                }
            }
        }
        None
    }

    let normalized = normalize_shell_path(path);
    let wide = to_wide(&normalized);

    // SAFETY: Inicialización COM STA en hilo worker; emparejada en `ComGuard`.
    let initialized =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    let mut full_pidl = std::ptr::null_mut();
    // SAFETY: `wide` es UTF-16 terminado en nulo y `full_pidl` es puntero de salida válido.
    unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut full_pidl, 0, None) }
        .map_err(|err| format!("No se pudo resolver la ruta en Google Drive: {err}"))?;
    if full_pidl.is_null() {
        return Err("No se pudo obtener el identificador de Shell para Google Drive.".to_owned());
    }
    let _pidl_guard = CoTaskMemGuard(full_pidl.cast::<c_void>());

    let mut child_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    // SAFETY: `full_pidl` sigue vivo en `_pidl_guard`; `SHBindToParent` devuelve el `IShellFolder` padre y el PIDL hijo relativo.
    let parent_folder: IShellFolder =
        unsafe { SHBindToParent(full_pidl as *const ITEMIDLIST, Some(&mut child_pidl)) }
            .map_err(|err| format!("No se pudo enlazar con la carpeta de Google Drive: {err}"))?;
    if child_pidl.is_null() {
        return Err("No se pudo localizar el elemento en Google Drive.".to_owned());
    }

    let child_slice = [child_pidl as *const ITEMIDLIST];
    // SAFETY: `parent_folder` es un `IShellFolder` válido y `child_slice` apunta dentro de `full_pidl`.
    let context_menu: IContextMenu = unsafe {
        parent_folder.GetUIObjectOf(
            windows::Win32::Foundation::HWND(std::ptr::null_mut()),
            &child_slice,
            None,
        )
    }
    .map_err(|err| format!("No se pudo obtener el menú contextual de Google Drive: {err}"))?;

    // SAFETY: `CreatePopupMenu` crea un menú temporal propiedad de `HMenuGuard`.
    let hmenu = unsafe { CreatePopupMenu() }
        .map_err(|err| format!("No se pudo crear el menú temporal: {err}"))?;
    let _menu_guard = HMenuGuard(hmenu);

    const ID_FIRST: u32 = 1;
    const ID_LAST: u32 = 0x7FFF;
    // SAFETY: `context_menu` y `hmenu` son válidos en este hilo STA.
    unsafe { context_menu.QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL) }
        .ok()
        .map_err(|err| format!("No se pudo consultar el menú de Google Drive: {err}"))?;

    let cmd_offset = find_drive_menu_command(hmenu, ID_FIRST, copy_link).ok_or_else(|| {
        "La extensión de Shell de Google Drive no expuso esta acción para el elemento seleccionado."
            .to_owned()
    })?;

    let invoke = CMINVOKECOMMANDINFO {
        cbSize: u32::try_from(std::mem::size_of::<CMINVOKECOMMANDINFO>()).unwrap_or(0),
        fMask: 0,
        hwnd: windows::Win32::Foundation::HWND(std::ptr::null_mut()),
        lpVerb: PCSTR(cmd_offset as usize as *const u8),
        lpParameters: PCSTR::null(),
        lpDirectory: PCSTR::null(),
        nShow: SW_SHOWNORMAL.0,
        dwHotKey: 0,
        hIcon: windows::Win32::Foundation::HANDLE(std::ptr::null_mut()),
    };

    // SAFETY: `invoke` tiene `cbSize` válido y `lpVerb` codifica el desplazamiento de comando válido.
    unsafe { context_menu.InvokeCommand(&invoke) }
        .map_err(|err| format!("No se pudo ejecutar la acción de Google Drive: {err}"))
}

#[cfg(not(windows))]
pub fn invoke_google_drive_context_action(_path: &Path, _copy_link: bool) -> Result<(), String> {
    Err("La integración con Google Drive solo está disponible en Windows.".to_owned())
}

/// Abre un protocolo/URL registrado en el Shell de Windows (`claude://...`, `https://...`, etc.).
/// Debe invocarse siempre desde un hilo worker.
#[cfg(windows)]
pub fn open_uri(uri: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_ASYNCOK, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let wide = to_wide(uri);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_ASYNCOK,
        lpFile: wide.as_ptr(),
        nShow: 1, // SW_SHOWNORMAL
        ..SHELLEXECUTEINFOW::default()
    };

    // SAFETY: `wide` es UTF-16 terminado en nulo válido durante `ShellExecuteExW`.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!(
            "No se pudo abrir «{uri}»: {}",
            std::io::Error::last_os_error()
        ))
    }
}

#[cfg(not(windows))]
pub fn open_uri(uri: &str) -> Result<(), String> {
    open::that(uri).map_err(|err| format!("No se pudo abrir «{uri}»: {err}"))
}

pub(crate) const DEFAULT_EXPLORER_VERB: &str = "yex_default";
#[cfg(test)]
pub(crate) const CONTEXT_MENU_VERB: &str = "OpenInYex";
const DEFAULT_EXPLORER_ROOTS: [&str; 2] = [
    r"Software\Classes\Directory\shell",
    r"Software\Classes\Drive\shell",
];

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ContextMenuRegistration {
    pub(crate) subkey: &'static str,
    pub(crate) command: String,
    pub(crate) icon: String,
}

#[cfg(test)]
pub(crate) fn build_context_menu_registrations(exe: &Path) -> [ContextMenuRegistration; 3] {
    let exe_str = normalize_shell_path(exe).to_string_lossy().into_owned();
    let icon = format!("{exe_str},0");
    [
        ContextMenuRegistration {
            subkey: r"Software\Classes\Directory\shell\OpenInYex",
            command: format!("\"{exe_str}\" \"%1\""),
            icon: icon.clone(),
        },
        ContextMenuRegistration {
            subkey: r"Software\Classes\Directory\Background\shell\OpenInYex",
            command: format!("\"{exe_str}\" \"%V\""),
            icon: icon.clone(),
        },
        ContextMenuRegistration {
            subkey: r"Software\Classes\Drive\shell\OpenInYex",
            command: format!("\"{exe_str}\" \"%1\""),
            icon,
        },
    ]
}

#[cfg(test)]
pub(crate) fn default_explorer_deleted_subkeys() -> [String; 2] {
    DEFAULT_EXPLORER_ROOTS.map(|root| format!(r"{root}\{DEFAULT_EXPLORER_VERB}"))
}

#[cfg(windows)]
struct OwnedHkey(windows_sys::Win32::System::Registry::HKEY);

#[cfg(windows)]
impl Drop for OwnedHkey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` es un `HKEY` abierto propiedad exclusiva de `OwnedHkey`.
            unsafe {
                windows_sys::Win32::System::Registry::RegCloseKey(self.0);
            }
        }
    }
}

/// Comprueba en `HKCU` si `yex` está configurado como explorador de carpetas predeterminado.
#[cfg(windows)]
pub fn is_default_folder_explorer() -> bool {
    if crate::updater::is_packaged_msix() {
        return false;
    }
    read_hkcu_default_value(DEFAULT_EXPLORER_ROOTS[0])
        .is_some_and(|value| value.eq_ignore_ascii_case(DEFAULT_EXPLORER_VERB))
}

#[cfg(not(windows))]
pub fn is_default_folder_explorer() -> bool {
    false
}

/// Activa o desactiva `yex` como explorador de carpetas predeterminado usando únicamente
/// claves por usuario en `HKCU\Software\Classes\Directory\shell` y `Drive\shell`.
#[cfg(windows)]
pub fn set_default_folder_explorer(enabled: bool) -> Result<(), String> {
    if crate::updater::is_packaged_msix() {
        return Err(
            "Esta opción solo está disponible en el instalador estándar o la versión portable."
                .to_owned(),
        );
    }

    if enabled {
        let exe = std::env::current_exe()
            .map_err(|err| format!("No se pudo localizar el ejecutable actual: {err}"))?;
        let exe_str = exe.to_string_lossy();
        let command = format!("\"{exe_str}\" \"%1\"");
        let icon = format!("{exe_str},0");

        for root in DEFAULT_EXPLORER_ROOTS {
            let verb_key = format!(r"{root}\{DEFAULT_EXPLORER_VERB}");
            let cmd_key = format!(r"{verb_key}\command");
            write_hkcu_string(&verb_key, None, "Open with yex")?;
            write_hkcu_string(&verb_key, Some("Icon"), &icon)?;
            write_hkcu_string(&cmd_key, None, &command)?;
            write_hkcu_string(root, None, DEFAULT_EXPLORER_VERB)?;
        }
    } else {
        for root in DEFAULT_EXPLORER_ROOTS {
            let verb_key = format!(r"{root}\{DEFAULT_EXPLORER_VERB}");
            delete_hkcu_tree(&verb_key);
            if read_hkcu_default_value(root)
                .is_some_and(|val| val.eq_ignore_ascii_case(DEFAULT_EXPLORER_VERB))
            {
                let _ = delete_hkcu_default_value(root);
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_default_folder_explorer(_enabled: bool) -> Result<(), String> {
    Err("Solo disponible en Windows.".to_owned())
}

#[cfg(windows)]
fn read_hkcu_default_value(subkey: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ, RegOpenKeyExW, RegQueryValueExW,
    };

    let wide_subkey = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: `wide_subkey` es UTF-16 terminado en nulo y `hkey` es un puntero de salida válido.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS || hkey.is_null() {
        return None;
    }
    let guard = OwnedHkey(hkey);

    let mut value_type = 0u32;
    let mut byte_len = 0u32;
    // SAFETY: Consulta de tamaño con buffer nulo sobre un `HKEY` válido.
    let status = unsafe {
        RegQueryValueExW(
            guard.0,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS || value_type != REG_SZ || byte_len == 0 || byte_len > 4096 {
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut actual_len = u32::try_from(buf.len() * 2).unwrap_or(0);
    // SAFETY: `buf` tiene capacidad exacta `actual_len` bytes para recibir la cadena UTF-16.
    let status = unsafe {
        RegQueryValueExW(
            guard.0,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut value_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut actual_len,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let units = (actual_len as usize / 2).min(buf.len());
    let trimmed = buf[..units]
        .iter()
        .position(|&ch| ch == 0)
        .unwrap_or(units);
    Some(String::from_utf16_lossy(&buf[..trimmed]))
}

#[cfg(windows)]
fn write_hkcu_string(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCreateKeyExW,
        RegSetValueExW,
    };

    let wide_subkey = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: `wide_subkey` es UTF-16 terminado en nulo y `hkey` se envuelve en `OwnedHkey`.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS || hkey.is_null() {
        return Err(format!("No se pudo abrir la clave HKCU\\{subkey} (código {status})."));
    }
    let guard = OwnedHkey(hkey);

    let wide_name = name.map(to_wide);
    let name_ptr = wide_name
        .as_ref()
        .map_or(std::ptr::null(), |buf| buf.as_ptr());
    let wide_value = to_wide(value);
    let byte_len = u32::try_from(wide_value.len() * 2).unwrap_or(0);
    // SAFETY: `wide_value` es UTF-16 terminado en nulo y `byte_len` coincide con su longitud en bytes.
    let status = unsafe {
        RegSetValueExW(
            guard.0,
            name_ptr,
            0,
            REG_SZ,
            wide_value.as_ptr().cast::<u8>(),
            byte_len,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!(
            "No se pudo escribir el valor en HKCU\\{subkey} (código {status})."
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn delete_hkcu_tree(subkey: &str) {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};

    let wide_subkey = to_wide(subkey);
    // SAFETY: `wide_subkey` es UTF-16 terminado en nulo bajo `HKEY_CURRENT_USER`.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, wide_subkey.as_ptr());
    }
}

#[cfg(windows)]
fn delete_hkcu_default_value(subkey: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, RegDeleteValueW, RegOpenKeyExW,
    };

    let wide_subkey = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: `wide_subkey` es UTF-16 terminado en nulo y `hkey` se envuelve en `OwnedHkey`.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS || hkey.is_null() {
        return Ok(());
    }
    let guard = OwnedHkey(hkey);
    // SAFETY: `guard.0` es un `HKEY` válido con `KEY_SET_VALUE`; `null` elimina el valor `(Default)`.
    let status = unsafe { RegDeleteValueW(guard.0, std::ptr::null()) };
    if status != ERROR_SUCCESS {
        return Err(format!(
            "No se pudo restaurar el valor predeterminado en HKCU\\{subkey} (código {status})."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_shell_path_strips_extended_prefix_for_standard_paths() {
        assert_eq!(
            normalize_shell_path(Path::new(r"\\?\C:\Users\Demo\foto.png")),
            PathBuf::from(r"C:\Users\Demo\foto.png")
        );
        assert_eq!(
            normalize_shell_path(Path::new(r"\\?\UNC\servidor\recurso\foto.jpg")),
            PathBuf::from(r"\\servidor\recurso\foto.jpg")
        );
        assert_eq!(
            normalize_shell_path(Path::new(r"\\?\unc\NAS\Media\clip.mp4")),
            PathBuf::from(r"\\NAS\Media\clip.mp4")
        );
        assert_eq!(
            normalize_shell_path(Path::new(r"C:\Users\Demo\normal.txt")),
            PathBuf::from(r"C:\Users\Demo\normal.txt")
        );
    }

    #[test]
    fn normalize_shell_path_preserves_long_paths() {
        let long_segment = "a".repeat(260);
        let long_local = PathBuf::from(format!(r"\\?\C:\{long_segment}\foto.png"));
        assert_eq!(normalize_shell_path(&long_local), long_local);

        let long_unc = PathBuf::from(format!(r"\\?\UNC\servidor\share\{long_segment}\foto.png"));
        assert_eq!(normalize_shell_path(&long_unc), long_unc);
    }

    #[test]
    fn resolve_windows_explorer_exe_uses_system_root() {
        let resolved = resolve_windows_explorer_exe();
        assert_eq!(
            resolved.file_name(),
            Some(std::ffi::OsStr::new("explorer.exe"))
        );
        let expected_root = std::env::var_os("SystemRoot")
            .filter(|value| !value.is_empty())
            .or_else(|| std::env::var_os("WINDIR").filter(|value| !value.is_empty()))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        assert_eq!(resolved, expected_root.join("explorer.exe"));
        assert!(!resolved.to_string_lossy().contains(r"\\?\"));
    }

    #[test]
    fn build_explorer_command_line_quotes_and_normalizes_paths() {
        let explorer = Path::new(r"C:\Windows\explorer.exe");
        let folder = build_explorer_command_line(
            explorer,
            Path::new(r"\\?\C:\Users\Demo\Proyecto con espacios"),
            false,
        );
        assert_eq!(
            folder,
            "\"C:\\Windows\\explorer.exe\" \"C:\\Users\\Demo\\Proyecto con espacios\""
        );

        let file = build_explorer_command_line(
            explorer,
            Path::new(r"\\?\C:\Users\Demo\notas.txt"),
            true,
        );
        assert_eq!(
            file,
            "\"C:\\Windows\\explorer.exe\" /select,\"C:\\Users\\Demo\\notas.txt\""
        );
    }

    #[test]
    fn normalize_shell_path_and_util_prefix_contract() {
        use crate::util::strip_extended_prefix;

        let short_extended = Path::new(r"\\?\C:\Users\Demo\foto.png");
        let short_clean = PathBuf::from(r"C:\Users\Demo\foto.png");
        assert_eq!(normalize_shell_path(short_extended), short_clean);
        assert_eq!(strip_extended_prefix(short_extended), short_clean);

        let long_clean = PathBuf::from(format!(r"C:\{}", "a".repeat(260)));
        let long_extended = PathBuf::from(format!(r"\\?\{}", long_clean.display()));
        assert_eq!(normalize_shell_path(&long_extended), long_extended);
        assert_eq!(strip_extended_prefix(&long_extended), long_clean);
        assert_eq!(normalize_shell_path(&long_clean), long_clean);
    }

    #[cfg(windows)]
    #[test]
    fn normalize_shell_path_preserves_long_paths_built_by_to_fs_path() {
        use crate::util::{strip_extended_prefix, to_fs_path};

        let long_clean = PathBuf::from(format!(r"C:\{}", "b".repeat(260)));
        let extended = to_fs_path(&long_clean);
        assert!(extended.to_string_lossy().starts_with(r"\\?\"));
        let normalized = normalize_shell_path(&extended);
        assert_eq!(normalized, extended.as_ref());
        assert_eq!(strip_extended_prefix(&normalized), long_clean);
    }

    #[test]
    fn merge_windows_pins_excludes_standard_and_deduplicates_case_insensitively() {
        let mut existing = vec![PathBuf::from(r"E:\DevelopProjects\yex")];
        let excluded = vec![
            PathBuf::from(r"C:\Users\Demo\Desktop"),
            PathBuf::from(r"C:\Users\Demo\Downloads"),
            PathBuf::from(r"C:\Users\Demo\Documents"),
        ];
        let discovered = vec![
            PathBuf::from(r"c:\users\demo\desktop\"),
            PathBuf::from(r"C:\Users\Demo\Downloads"),
            PathBuf::from(r"e:\developprojects\yex\"),
            PathBuf::from(r"D:\Work\ClientA"),
            PathBuf::from(r"d:\work\clienta"),
            PathBuf::from(r"D:\Work\ClientB"),
        ];

        let added = merge_windows_pins(&mut existing, discovered, &excluded);
        assert_eq!(added, 2);
        assert_eq!(
            existing,
            vec![
                PathBuf::from(r"E:\DevelopProjects\yex"),
                PathBuf::from(r"D:\Work\ClientA"),
                PathBuf::from(r"D:\Work\ClientB"),
            ]
        );
    }

    #[test]
    fn recent_and_pinned_paths_on_sleeping_drive_do_not_trigger_disk_io() {
        let mut verified = Vec::new();
        let filtered = filter_windows_quick_access_pins_with(
            vec![
                PathBuf::from(r"F:\odrive"),
                PathBuf::from(r"F:\odrive\"),
                PathBuf::from(r"\\?\F:\odrive"),
                PathBuf::from(r"C:\existing"),
            ],
            |path| crate::network::drive_letter(path) == Some('F'),
            |path| {
                verified.push(path.to_path_buf());
                crate::util::same_path(path, Path::new(r"C:\existing"))
            },
        );

        assert_eq!(
            filtered,
            vec![
                PathBuf::from(r"F:\odrive"),
                PathBuf::from(r"C:\existing"),
            ]
        );
        assert!(
            verified
                .iter()
                .all(|path| crate::network::drive_letter(path) != Some('F')),
            "no debe verificarse el disco de una ruta dormida: {verified:?}"
        );
        assert_eq!(verified.len(), 1);
    }

    #[test]
    fn context_menu_registrations_cover_folder_background_drive_without_colliding_with_default_explorer()
    {
        let exe = Path::new(r"C:\Users\Demo User\AppData\Local\Programs\yex\yex.exe");
        let entries = build_context_menu_registrations(exe);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].subkey, r"Software\Classes\Directory\shell\OpenInYex");
        assert_eq!(
            entries[0].command,
            r#""C:\Users\Demo User\AppData\Local\Programs\yex\yex.exe" "%1""#
        );
        assert_eq!(
            entries[1].subkey,
            r"Software\Classes\Directory\Background\shell\OpenInYex"
        );
        assert_eq!(
            entries[1].command,
            r#""C:\Users\Demo User\AppData\Local\Programs\yex\yex.exe" "%V""#
        );
        assert_eq!(entries[2].subkey, r"Software\Classes\Drive\shell\OpenInYex");
        assert_eq!(
            entries[2].command,
            r#""C:\Users\Demo User\AppData\Local\Programs\yex\yex.exe" "%1""#
        );
        for entry in &entries {
            assert_eq!(
                entry.icon,
                r"C:\Users\Demo User\AppData\Local\Programs\yex\yex.exe,0"
            );
            assert!(entry.subkey.ends_with(CONTEXT_MENU_VERB));
        }

        // El toggle de explorador predeterminado solo toca `yex_default` y nunca borra `OpenInYex`.
        let deleted_on_disable = default_explorer_deleted_subkeys();
        assert_ne!(CONTEXT_MENU_VERB, DEFAULT_EXPLORER_VERB);
        for entry in &entries {
            assert!(
                !deleted_on_disable
                    .iter()
                    .any(|deleted| deleted.eq_ignore_ascii_case(entry.subkey)),
                "desactivar explorador predeterminado no debe borrar {}",
                entry.subkey
            );
        }
    }
}
