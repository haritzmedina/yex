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

    let candidate = if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
        format!(r"\\{}", &rest[4..])
    } else {
        rest.to_owned()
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
        return Err(format!(
            "No se pudo abrir «{}»: {}",
            normalized.display(),
            std::io::Error::last_os_error()
        ));
    }

    // Respaldo seguro solo si falla la resolución del PIDL.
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
}
