//! Diálogos nativos del Explorador de Windows.

use std::path::{Path, PathBuf};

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
fn show_multi_properties(paths: &[PathBuf]) -> Result<(), String> {
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IDataObject,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, ILFree, SHCreateShellItemArrayFromIDLists, SHMultiFileProperties,
        SHParseDisplayName,
    };
    use windows::core::PCWSTR;

    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let should_uninitialize = initialized.is_ok();

    let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());
    let result = (|| {
        for path in paths {
            let wide = to_wide(path);
            let mut pidl = std::ptr::null_mut();
            unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None) }
                .map_err(|err| format!("No se pudo preparar «{}»: {err}", path.display()))?;
            pidls.push(pidl);
        }

        let const_pidls: Vec<*const ITEMIDLIST> = pidls
            .iter()
            .map(|pidl| *pidl as *const ITEMIDLIST)
            .collect();
        let array = unsafe { SHCreateShellItemArrayFromIDLists(&const_pidls) }
            .map_err(|err| format!("No se pudo agrupar la selección: {err}"))?;
        let data_object: IDataObject = unsafe { array.BindToHandler(None, &BHID_DataObject) }
            .map_err(|err| format!("No se pudo preparar la selección: {err}"))?;
        unsafe { SHMultiFileProperties(&data_object, 0) }
            .map_err(|err| format!("No se pudo abrir Propiedades: {err}"))
    })();

    for pidl in pidls {
        unsafe {
            ILFree(Some(pidl as *const ITEMIDLIST));
        }
    }
    if should_uninitialize {
        unsafe {
            CoUninitialize();
        }
    }

    result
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
