//! Extensión COM ligera (`IExplorerCommand`) para el menú contextual moderno
//! de Windows 11 ("Abrir con yex").

#![cfg(windows)]

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_NOTIMPL,
    E_OUTOFMEMORY, E_POINTER, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::Com::{
    CoTaskMemAlloc, CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl,
};
use windows::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::UI::Shell::{
    ECF_DEFAULT, ECS_ENABLED, IEnumExplorerCommand, IExplorerCommand, IExplorerCommand_Impl,
    IShellItemArray, SIGDN_FILESYSPATH,
};
use windows::core::{BOOL, Error, GUID, HRESULT, IUnknown, Interface, PWSTR, Ref, Result, implement};

/// CLSID fijo (UUID v4) registrado en `AppxManifest.xml` para "Abrir con yex".
/// `{9F4E2B61-7C3A-4D85-A1B2-6E8F0C4D9A31}`
pub const CLSID_OPEN_WITH_YEX: GUID = GUID::from_u128(0x9f4e_2b61_7c3a_4d85_a1b2_6e8f_0c4d_9a31);

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn localized_title_for_lang_id(lang_id: u16) -> &'static str {
    match lang_id & 0x03FF {
        0x0A => "Abrir con yex",
        0x2D => "Ireki yex-ekin",
        0x0C => "Ouvrir avec yex",
        0x07 => "Mit yex öffnen",
        0x16 => "Abrir com yex",
        0x10 => "Apri con yex",
        _ => "Open with yex",
    }
}

fn localized_tooltip_for_lang_id(lang_id: u16) -> &'static str {
    match lang_id & 0x03FF {
        0x0A => "Abrir esta carpeta con yex",
        0x2D => "Ireki karpeta hau yex-ekin",
        0x0C => "Ouvrir ce dossier avec yex",
        0x07 => "Diesen Ordner mit yex öffnen",
        0x16 => "Abrir esta pasta com yex",
        0x10 => "Apri questa cartella con yex",
        _ => "Open this folder with yex",
    }
}

fn current_ui_lang_id() -> u16 {
    // SAFETY: `GetUserDefaultUILanguage` no toma punteros ni tiene precondiciones de memoria.
    unsafe { GetUserDefaultUILanguage() }
}

struct CoTaskMemGuard(*mut c_void);

impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: El puntero fue devuelto por el asignador COM (`CoTaskMemAlloc` / API Shell)
            // y es propiedad exclusiva de esta guarda.
            unsafe {
                CoTaskMemFree(Some(self.0.cast_const()));
            }
        }
    }
}

static DLL_MODULE: AtomicUsize = AtomicUsize::new(0);
static OBJECT_COUNT: AtomicUsize = AtomicUsize::new(0);
static LOCK_COUNT: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(
    hinst_dll: HMODULE,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> BOOL {
    catch_unwind(AssertUnwindSafe(|| {
        if fdw_reason == DLL_PROCESS_ATTACH {
            DLL_MODULE.store(hinst_dll.0 as usize, Ordering::Release);
            // SAFETY: `hinst_dll` es el módulo válido entregado por el cargador de Windows
            // durante `DLL_PROCESS_ATTACH`.
            unsafe {
                let _ = DisableThreadLibraryCalls(hinst_dll);
            }
        }
        BOOL(1)
    }))
    .unwrap_or(BOOL(0))
}

#[unsafe(no_mangle)]
/// Punto de entrada COM estándar para instanciar `IClassFactory`.
///
/// # Safety
/// Los punteros `rclsid`, `riid` y `ppv` deben cumplir el contrato COM de `DllGetClassObject`.
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppv` no es nulo y el contrato COM garantiza que apunta a memoria escribible.
        unsafe {
            *ppv = ptr::null_mut();
        }
        if rclsid.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }

        // SAFETY: `rclsid` no es nulo y apunta a un `GUID` válido según el contrato COM.
        let clsid = unsafe { *rclsid };
        if clsid != CLSID_OPEN_WITH_YEX {
            return CLASS_E_CLASSNOTAVAILABLE;
        }

        let factory: IClassFactory = ClassFactory::new().into();
        // SAFETY: `riid` y `ppv` fueron validados como no nulos y cumplen el contrato `QueryInterface`.
        unsafe { factory.query(riid, ppv) }
    }))
    .unwrap_or(E_FAIL)
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    catch_unwind(|| {
        if OBJECT_COUNT.load(Ordering::Acquire) == 0 && LOCK_COUNT.load(Ordering::Acquire) == 0 {
            S_OK
        } else {
            S_FALSE
        }
    })
    .unwrap_or(S_FALSE)
}

#[implement(IClassFactory)]
struct ClassFactory;

impl ClassFactory {
    fn new() -> Self {
        OBJECT_COUNT.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for ClassFactory {
    fn drop(&mut self) {
        OBJECT_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
}

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<'_, IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> Result<()> {
        if ppvobject.is_null() {
            return Err(Error::from(E_POINTER));
        }
        // SAFETY: `ppvobject` no es nulo y el contrato COM garantiza un puntero de salida válido.
        unsafe {
            *ppvobject = ptr::null_mut();
        }
        if punkouter.is_some() {
            return Err(Error::from(CLASS_E_NOAGGREGATION));
        }
        if riid.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }

        let command: IExplorerCommand = OpenWithYexCommand::new().into();
        // SAFETY: `riid` y `ppvobject` han sido validados como no nulos.
        unsafe { command.query(riid, ppvobject).ok() }
    }

    fn LockServer(&self, flock: BOOL) -> Result<()> {
        if flock.as_bool() {
            LOCK_COUNT.fetch_add(1, Ordering::AcqRel);
        } else {
            let mut current = LOCK_COUNT.load(Ordering::Acquire);
            while current > 0 {
                match LOCK_COUNT.compare_exchange_weak(
                    current,
                    current - 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(next) => current = next,
                }
            }
        }
        Ok(())
    }
}

#[implement(IExplorerCommand)]
struct OpenWithYexCommand;

impl OpenWithYexCommand {
    fn new() -> Self {
        OBJECT_COUNT.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for OpenWithYexCommand {
    fn drop(&mut self) {
        OBJECT_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
}

impl IExplorerCommand_Impl for OpenWithYexCommand_Impl {
    fn GetTitle(&self, _psiitemarray: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        alloc_co_task_mem_wide(localized_title_for_lang_id(current_ui_lang_id()))
    }

    fn GetIcon(&self, _psiitemarray: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        let exe_path = resolve_yex_exe_path().ok_or_else(|| Error::from(E_NOTIMPL))?;
        alloc_co_task_mem_wide(&format_icon_location(&exe_path))
    }

    fn GetToolTip(&self, _psiitemarray: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        alloc_co_task_mem_wide(localized_tooltip_for_lang_id(current_ui_lang_id()))
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(CLSID_OPEN_WITH_YEX)
    }

    fn GetState(
        &self,
        _psiitemarray: Ref<'_, IShellItemArray>,
        _foktobeslow: BOOL,
    ) -> Result<u32> {
        Ok(ECS_ENABLED.0 as u32)
    }

    fn Invoke(
        &self,
        psiitemarray: Ref<'_, IShellItemArray>,
        _pbc: Ref<'_, IBindCtx>,
    ) -> Result<()> {
        let exe_path = resolve_yex_exe_path().ok_or_else(Error::from_thread)?;
        let target_dir = psiitemarray
            .as_ref()
            .and_then(|array| extract_first_filesystem_path(array).ok());

        let mut cmd = Command::new(&exe_path);
        cmd.creation_flags(CREATE_NO_WINDOW);
        for arg in build_launch_args(target_dir.as_deref()) {
            cmd.arg(arg);
        }

        cmd.spawn().map_err(|_| Error::from_thread())?;
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Err(Error::from(E_NOTIMPL))
    }
}

fn alloc_co_task_mem_wide(text: &str) -> Result<PWSTR> {
    let wide: Vec<u16> = OsString::from(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();
    // SAFETY: `CoTaskMemAlloc` acepta cualquier tamaño en bytes y devuelve `null` si falla.
    let mem = unsafe { CoTaskMemAlloc(byte_len) };
    if mem.is_null() {
        return Err(Error::from(E_OUTOFMEMORY));
    }
    // SAFETY: `mem` es no nulo, tiene al menos `byte_len` bytes válidos y no solapa con `wide`.
    unsafe {
        ptr::copy_nonoverlapping(wide.as_ptr(), mem.cast::<u16>(), wide.len());
    }
    Ok(PWSTR(mem.cast::<u16>()))
}

fn extract_first_filesystem_path(array: &IShellItemArray) -> Result<PathBuf> {
    // SAFETY: `array` es una referencia COM válida recibida desde el Shell.
    let count = unsafe { array.GetCount()? };
    if count == 0 {
        return Err(Error::from(E_INVALIDARG));
    }
    // SAFETY: `count > 0`, por lo que el índice 0 existe en `array`.
    let item = unsafe { array.GetItemAt(0)? };
    // SAFETY: `item` es un `IShellItem` válido; `GetDisplayName` devuelve memoria asignada con `CoTaskMemAlloc`.
    let raw_name = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH)? };
    if raw_name.0.is_null() {
        return Err(Error::from(E_POINTER));
    }
    let _guard = CoTaskMemGuard(raw_name.0.cast());
    // SAFETY: `raw_name.0` es un puntero UTF-16 terminado en nulo válido mientras `_guard` viva.
    let slice = unsafe {
        let mut len = 0usize;
        while *raw_name.0.add(len) != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(raw_name.0, len)
    };
    Ok(PathBuf::from(OsString::from_wide(slice)))
}

fn resolve_yex_exe_path() -> Option<PathBuf> {
    let raw_handle = DLL_MODULE.load(Ordering::Acquire);
    let module = if raw_handle == 0 {
        None
    } else {
        Some(HMODULE(raw_handle as *mut c_void))
    };

    let mut buffer = vec![0u16; 32_768];
    // SAFETY: `buffer` es escribible y su longitud coincide con el slice entregado a `GetModuleFileNameW`.
    let len = unsafe { GetModuleFileNameW(module, &mut buffer) } as usize;
    if len == 0 || len >= buffer.len() {
        return None;
    }
    let dll_path = PathBuf::from(OsString::from_wide(&buffer[..len]));
    resolve_yex_exe_from_dll_path(&dll_path)
}

fn resolve_yex_exe_from_dll_path(dll_path: &Path) -> Option<PathBuf> {
    Some(dll_path.parent()?.join("yex.exe"))
}

fn format_icon_location(exe_path: &Path) -> String {
    format!("{},0", exe_path.display())
}

fn build_launch_args(target_dir: Option<&Path>) -> Vec<OsString> {
    let Some(path) = target_dir else {
        return Vec::new();
    };
    let text = path.to_string_lossy();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let normalized = if matches!(trimmed.as_bytes(), [drive, b':'] if drive.is_ascii_alphabetic()) {
        format!("{trimmed}\\")
    } else {
        trimmed.to_owned()
    };
    vec![OsString::from(normalized)]
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    static COM_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn clsid_matches_manifest_guid() {
        assert_eq!(
            format!("{:?}", CLSID_OPEN_WITH_YEX).to_uppercase(),
            "9F4E2B61-7C3A-4D85-A1B2-6E8F0C4D9A31"
        );
    }

    #[test]
    fn resolves_sibling_yex_exe_and_icon_location() {
        let dll = Path::new(r"C:\Program Files\WindowsApps\hmsoft.yex_1.0.0.0_x64\yex_shell_ext.dll");
        let exe = resolve_yex_exe_from_dll_path(dll).expect("debe resolver yex.exe");
        assert_eq!(
            exe,
            Path::new(r"C:\Program Files\WindowsApps\hmsoft.yex_1.0.0.0_x64\yex.exe")
        );
        assert_eq!(
            format_icon_location(&exe),
            r"C:\Program Files\WindowsApps\hmsoft.yex_1.0.0.0_x64\yex.exe,0"
        );
    }

    #[test]
    fn localized_strings_cover_supported_languages_with_english_fallback() {
        assert_eq!(localized_title_for_lang_id(0x0409), "Open with yex");
        assert_eq!(localized_title_for_lang_id(0x0C0A), "Abrir con yex");
        assert_eq!(localized_title_for_lang_id(0x042D), "Ireki yex-ekin");
        assert_eq!(localized_title_for_lang_id(0x040C), "Ouvrir avec yex");
        assert_eq!(localized_title_for_lang_id(0x0407), "Mit yex öffnen");
        assert_eq!(localized_title_for_lang_id(0x0416), "Abrir com yex");
        assert_eq!(localized_title_for_lang_id(0x0410), "Apri con yex");
        assert_eq!(localized_title_for_lang_id(0x0411), "Open with yex");

        assert_eq!(localized_tooltip_for_lang_id(0x0409), "Open this folder with yex");
        assert_eq!(localized_tooltip_for_lang_id(0x0C0A), "Abrir esta carpeta con yex");
        assert_eq!(localized_tooltip_for_lang_id(0x0407), "Diesen Ordner mit yex öffnen");
        assert_eq!(localized_tooltip_for_lang_id(0x0410), "Apri questa cartella con yex");
    }

    #[test]
    fn alloc_co_task_mem_wide_roundtrip() {
        let expected = localized_title_for_lang_id(current_ui_lang_id());
        let pwstr = alloc_co_task_mem_wide(expected).expect("debe asignar cadena COM");
        // SAFETY: `pwstr` fue devuelto por `alloc_co_task_mem_wide` con memoria COM válida terminada en nulo.
        unsafe {
            let text = pwstr.to_string().expect("UTF-16 válido");
            CoTaskMemFree(Some(pwstr.0.cast()));
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn class_factory_creates_explorer_command_and_updates_unload_state() {
        let _guard = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut factory_ptr: *mut c_void = ptr::null_mut();
        // SAFETY: Punteros válidos en pila que cumplen el contrato COM de `DllGetClassObject`.
        let hr = unsafe {
            DllGetClassObject(
                &CLSID_OPEN_WITH_YEX,
                &IClassFactory::IID,
                &mut factory_ptr,
            )
        };
        assert_eq!(hr, S_OK);
        assert!(!factory_ptr.is_null());
        assert_eq!(DllCanUnloadNow(), S_FALSE);

        // SAFETY: `factory_ptr` es un puntero `IClassFactory` válido devuelto por `DllGetClassObject`.
        let factory = unsafe { IClassFactory::from_raw(factory_ptr) };
        // SAFETY: `factory` es un `IClassFactory` válido sin agregación (`None`).
        let command: IExplorerCommand = unsafe {
            factory
                .CreateInstance(None)
                .expect("debe crear IExplorerCommand")
        };

        let expected_title = localized_title_for_lang_id(current_ui_lang_id());
        // SAFETY: `command` es una instancia COM válida de `IExplorerCommand` y `title` se libera con `CoTaskMemFree`.
        unsafe {
            let title = command.GetTitle(None).expect("GetTitle");
            let title_str = title.to_string().expect("UTF-16 válido");
            CoTaskMemFree(Some(title.0.cast()));
            assert_eq!(title_str, expected_title);

            assert_eq!(command.GetCanonicalName().expect("GetCanonicalName"), CLSID_OPEN_WITH_YEX);
            assert_eq!(command.GetState(None, false).expect("GetState"), ECS_ENABLED.0 as u32);
            assert_eq!(command.GetFlags().expect("GetFlags"), ECF_DEFAULT.0 as u32);
            assert!(command.EnumSubCommands().is_err());
        }

        drop(command);
        drop(factory);
        assert_eq!(DllCanUnloadNow(), S_OK);
    }

    #[test]
    fn rejects_unknown_clsid() {
        let mut factory_ptr: *mut c_void = ptr::null_mut();
        let other = GUID::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
        // SAFETY: Punteros válidos en pila que cumplen el contrato COM de `DllGetClassObject`.
        let hr = unsafe { DllGetClassObject(&other, &IClassFactory::IID, &mut factory_ptr) };
        assert_eq!(hr, CLASS_E_CLASSNOTAVAILABLE);
        assert!(factory_ptr.is_null());
    }

    #[test]
    fn lock_server_underflow_does_not_prevent_unload() {
        let _guard = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut factory_ptr: *mut c_void = ptr::null_mut();
        // SAFETY: Punteros válidos en pila que cumplen el contrato COM de `DllGetClassObject`.
        let hr = unsafe {
            DllGetClassObject(
                &CLSID_OPEN_WITH_YEX,
                &IClassFactory::IID,
                &mut factory_ptr,
            )
        };
        assert_eq!(hr, S_OK);
        // SAFETY: `factory_ptr` es un `IClassFactory` válido devuelto por `DllGetClassObject`.
        let factory = unsafe { IClassFactory::from_raw(factory_ptr) };

        // SAFETY: `factory` es una instancia COM válida de `IClassFactory`.
        unsafe {
            factory.LockServer(false).expect("unlock en cero no debe fallar");
            factory.LockServer(true).expect("lock");
            assert_eq!(LOCK_COUNT.load(Ordering::Acquire), 1);
            factory.LockServer(false).expect("unlock");
            factory.LockServer(false).expect("unlock extra saturado");
        }
        assert_eq!(LOCK_COUNT.load(Ordering::Acquire), 0);

        drop(factory);
        assert_eq!(DllCanUnloadNow(), S_OK);
    }

    #[test]
    fn build_launch_args_handles_folders_with_spaces_drives_and_empty_targets() {
        assert!(build_launch_args(None).is_empty());
        assert!(build_launch_args(Some(Path::new("   "))).is_empty());
        assert_eq!(
            build_launch_args(Some(Path::new(r"C:\Users\Demo\Proyecto con espacios"))),
            vec![OsString::from(r"C:\Users\Demo\Proyecto con espacios")]
        );
        assert_eq!(
            build_launch_args(Some(Path::new(r"E:\"))),
            vec![OsString::from(r"E:\")]
        );
        assert_eq!(
            build_launch_args(Some(Path::new("F:"))),
            vec![OsString::from(r"F:\")]
        );
        assert_eq!(
            build_launch_args(Some(Path::new(r"\\nas\share\carpeta con espacios"))),
            vec![OsString::from(r"\\nas\share\carpeta con espacios")]
        );
    }

    #[test]
    fn msix_and_sparse_manifests_use_valid_desktop5_item_types_and_clsid() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("packaging")
            .join("msix");
        let expected_clsid = format!("{:?}", CLSID_OPEN_WITH_YEX).to_uppercase();

        for file in ["AppxManifest.xml", "SparseAppxManifest.xml"] {
            let content = std::fs::read_to_string(manifest_dir.join(file))
                .expect("leer manifiesto Appx");
            assert!(
                content.contains(&expected_clsid),
                "{file} debe referenciar el CLSID {expected_clsid}"
            );

            let mut found_types = Vec::new();
            let mut rest = content.as_str();
            while let Some(pos) = rest.find("<desktop5:ItemType") {
                rest = &rest[pos..];
                let tag_end = rest.find('>').expect("cierre de etiqueta ItemType");
                let tag = &rest[..tag_end];
                let type_start = tag.find("Type=\"").expect("atributo Type") + 6;
                let type_end = tag[type_start..].find('"').expect("fin de Type");
                let item_type = &tag[type_start..type_start + type_end];
                let valid = item_type == "*"
                    || item_type == "Directory"
                    || item_type == r"Directory\Background"
                    || (item_type.starts_with('.')
                        && item_type.len() > 1
                        && !item_type.contains('\\'));
                assert!(
                    valid,
                    "{file}: Type=\"{item_type}\" viola el esquema XSD desktop5:ItemType"
                );
                found_types.push(item_type.to_owned());
                rest = &rest[tag_end + 1..];
            }
            assert!(found_types.contains(&"Directory".to_owned()), "{file}");
            assert!(
                found_types.contains(&r"Directory\Background".to_owned()),
                "{file}"
            );
        }
    }
}
