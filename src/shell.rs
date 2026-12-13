//! Diálogos nativos del Explorador de Windows.

use std::path::Path;

/// Abre el diálogo nativo de propiedades de Windows para un archivo, carpeta o
/// raíz de unidad.
#[cfg(windows)]
pub fn show_properties(path: &Path) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let verb = to_wide("properties");
    let file = to_wide(path);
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

#[cfg(not(windows))]
pub fn show_properties(_path: &Path) -> Result<(), String> {
    Err("Las propiedades de Windows solo están disponibles en Windows.".to_owned())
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
