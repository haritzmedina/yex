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
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::{SHParseDisplayName};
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

    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    let mut pidl = std::ptr::null_mut();
    let pidl_ok =
        unsafe { SHParseDisplayName(PCWSTR(wide_path.as_ptr()), None, &mut pidl, 0, None) }.is_ok()
            && !pidl.is_null();

    if pidl_ok {
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_INVOKEIDLIST | SEE_MASK_ASYNCOK;
        info.lpIDList = pidl as *mut c_void;
        info.lpVerb = std::ptr::null();
        info.lpFile = std::ptr::null();
        info.lpDirectory = dir_ptr;
        info.nShow = 1; // SW_SHOWNORMAL

        let ok = unsafe { ShellExecuteExW(&mut info) };
        unsafe {
            CoTaskMemFree(Some(pidl as *const c_void));
        }
        if ok != 0 {
            return Ok(());
        }
    }

    // Reintenta con la ruta estándar si el Shell no acepta el PIDL.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_ASYNCOK;
    info.lpVerb = std::ptr::null();
    info.lpFile = wide_path.as_ptr();
    info.lpDirectory = dir_ptr;
    info.nShow = 1; // SW_SHOWNORMAL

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
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_INVOKEIDLIST;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = 1; // SW_SHOWNORMAL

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
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
        IDataObject,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, ILFindLastID, SHCreateDataObject, SHCreateShellItemArrayFromIDLists,
        SHMultiFileProperties, SHParseDisplayName,
    };
    use windows::core::PCWSTR;

    let normalized: Vec<PathBuf> = paths.iter().map(|p| normalize_shell_path(p)).collect();

    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    let mut owned_pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(normalized.len() + 1);
    let result = (|| {
        // Camino preferente: carpeta padre común + PIDLs hijos con SHCreateDataObject.
        if let Some(parent) = common_parent(&normalized) {
            let parent_wide = to_wide(&parent);
            let mut parent_pidl = std::ptr::null_mut();
            if unsafe {
                SHParseDisplayName(PCWSTR(parent_wide.as_ptr()), None, &mut parent_pidl, 0, None)
            }
            .is_ok()
                && !parent_pidl.is_null()
            {
                owned_pidls.push(parent_pidl);
                let mut child_pidls: Vec<*const ITEMIDLIST> =
                    Vec::with_capacity(normalized.len());
                let mut all_ok = true;
                for path in &normalized {
                    let wide = to_wide(path);
                    let mut full_pidl = std::ptr::null_mut();
                    if unsafe {
                        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut full_pidl, 0, None)
                    }
                    .is_ok()
                        && !full_pidl.is_null()
                    {
                        owned_pidls.push(full_pidl);
                        let child = unsafe { ILFindLastID(full_pidl as *const ITEMIDLIST) };
                        child_pidls.push(child as *const ITEMIDLIST);
                    } else {
                        all_ok = false;
                        break;
                    }
                }
                if all_ok
                    && let Ok(data_object) = unsafe {
                        SHCreateDataObject::<_, IDataObject>(
                            Some(parent_pidl as *const ITEMIDLIST),
                            Some(&child_pidls),
                            None,
                        )
                    }
                {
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
            unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None) }
                .map_err(|err| format!("No se pudo preparar «{}»: {err}", path.display()))?;
            owned_pidls.push(pidl);
            full_pidls.push(pidl as *const ITEMIDLIST);
        }

        let array = unsafe { SHCreateShellItemArrayFromIDLists(&full_pidls) }
            .map_err(|err| format!("No se pudo agrupar la selección: {err}"))?;
        let data_object: IDataObject = unsafe { array.BindToHandler(None, &BHID_DataObject) }
            .map_err(|err| format!("No se pudo preparar la selección: {err}"))?;
        unsafe { SHMultiFileProperties(&data_object, 0) }
            .map_err(|err| format!("No se pudo abrir Propiedades: {err}"))
    })();

    for pidl in owned_pidls {
        unsafe {
            CoTaskMemFree(Some(pidl as *const c_void));
        }
    }

    result
}

#[cfg(windows)]
struct ComGuard {
    should_uninitialize: bool,
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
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

/// Carpetas estándar del usuario que ya se muestran en la sección
/// *ACCESOS RÁPIDOS* y no deben duplicarse dentro de *FIJADOS*.
pub fn standard_quick_access_dirs() -> Vec<PathBuf> {
    [
        dirs::desktop_dir(),
        dirs::download_dir(),
        dirs::document_dir(),
        dirs::picture_dir(),
        dirs::audio_dir(),
        dirs::video_dir(),
    ]
    .into_iter()
    .flatten()
    .filter(|path| !path.as_os_str().is_empty())
    .collect()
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
    use std::collections::HashSet;
    use std::ffi::c_void;
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2, SHCreateItemFromParsingName,
        SIGDN_FILESYSPATH,
    };
    use windows::core::{Interface, w};

    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    let mut pkey_is_pinned = PROPERTYKEY::default();
    unsafe { PSGetPropertyKeyFromName(w!("System.Home.IsPinned"), &mut pkey_is_pinned) }
        .map_err(|err| format!("No se pudo resolver System.Home.IsPinned: {err}"))?;

    let quick_access: IShellItem = unsafe {
        SHCreateItemFromParsingName(
            w!(r"shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"),
            None,
        )
    }
    .map_err(|err| format!("No se pudo abrir Acceso rápido de Windows: {err}"))?;

    let enumerator: IEnumShellItems = unsafe { quick_access.BindToHandler(None, &BHID_EnumItems) }
        .map_err(|err| format!("No se pudo enumerar Acceso rápido de Windows: {err}"))?;

    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    let mut batch: [Option<IShellItem>; 16] = Default::default();

    loop {
        let mut fetched = 0u32;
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
                .and_then(|item2| unsafe { item2.GetBool(&pkey_is_pinned) }.ok())
                .is_some_and(|flag| flag.as_bool());
            if !is_pinned {
                continue;
            }
            let Ok(pwstr) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
                continue;
            };
            let raw = unsafe { pwstr.to_string() }.unwrap_or_default();
            unsafe {
                CoTaskMemFree(Some(pwstr.0 as *const c_void));
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let path = normalize_shell_path(Path::new(trimmed));
            if !path.is_dir() {
                continue;
            }
            let key = path.to_string_lossy().to_lowercase();
            if seen.insert(key) {
                paths.push(path);
            }
        }
    }

    Ok(paths)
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
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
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

    let initialized = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    };
    let _com_guard = ComGuard {
        should_uninitialize: initialized.is_ok(),
    };

    // Para desfijar, Windows registra el verbo `unpinfromhome` sobre el elemento
    // dentro de la carpeta virtual de Acceso rápido.
    if !pin
        && let Ok(quick_access) = unsafe {
            SHCreateItemFromParsingName::<_, _, IShellItem>(
                w!(r"shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"),
                None,
            )
        }
        && let Ok(enumerator) =
            unsafe { quick_access.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) }
    {
        let mut batch: [Option<IShellItem>; 16] = Default::default();
        'search: loop {
            let mut fetched = 0u32;
            if unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) }.is_err() || fetched == 0 {
                break;
            }
            for slot in batch.iter_mut().take(fetched as usize) {
                let Some(item) = slot.take() else {
                    continue;
                };
                let Ok(pwstr) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
                    continue;
                };
                let raw = unsafe { pwstr.to_string() }.unwrap_or_default();
                unsafe {
                    CoTaskMemFree(Some(pwstr.0 as *const c_void));
                }
                let candidate = normalize_shell_path(Path::new(raw.trim()));
                if !crate::util::same_path(&candidate, &normalized) {
                    continue;
                }
                if let Ok(pidl) = unsafe { SHGetIDListFromObject(&item) }
                    && !pidl.is_null()
                {
                    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
                    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
                    info.fMask = SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI;
                    info.lpIDList = pidl as *mut c_void;
                    info.lpVerb = verb.as_ptr();
                    info.nShow = 0; // SW_HIDE
                    let ok = unsafe { ShellExecuteExW(&mut info) };
                    unsafe {
                        CoTaskMemFree(Some(pidl as *const c_void));
                    }
                    if ok != 0 {
                        return Ok(());
                    }
                }
                break 'search;
            }
        }
    }

    let file = to_wide(&normalized);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = 0; // SW_HIDE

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
}
