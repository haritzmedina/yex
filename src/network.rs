//! Rutas UNC, enumeración de recursos compartidos y autenticación SMB.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Códigos Win32 para los que tiene sentido pedir credenciales SMB.
const AUTH_STATUS: [u32; 4] = [5, 86, 1326, 1909];

#[derive(Clone, Debug)]
pub struct SmbAuthRequest {
    pub server: String,
    pub remote: String,
    pub target: PathBuf,
}

#[derive(Clone, Debug)]
pub struct NetworkFailure {
    pub message: String,
    pub status: Option<u32>,
}

impl NetworkFailure {
    pub fn with_status(status: u32) -> Self {
        Self {
            message: win32_error_message(status),
            status: Some(status),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ShareInfo {
    pub name: String,
}

/// Normaliza `smb://servidor/recurso`, `//servidor/recurso` y UNC a `\\servidor\recurso`.
pub fn normalize_path_input(input: &str) -> String {
    let trimmed = input.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }

    let lower = trimmed.to_ascii_lowercase();
    let smb = lower.starts_with("smb://") || lower.starts_with("smb:");
    let network = smb || trimmed.starts_with("//");
    if !network {
        return trimmed.to_owned();
    }

    let body = if lower.starts_with("smb://") {
        &trimmed[6..]
    } else if lower.starts_with("smb:") {
        &trimmed[4..]
    } else {
        trimmed
    };

    let parts: Vec<&str> = body
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return String::new();
    }

    format!(r"\\{}", parts.join("\\"))
}

pub fn is_unc_path(path: &Path) -> bool {
    unc_parts(path).is_some()
}

/// Letra de unidad de una ruta (`C:\...`, `Y:\...`), en mayúscula.
pub fn drive_letter(path: &Path) -> Option<char> {
    let text = path.as_os_str().to_string_lossy();
    let mut chars = text.chars();
    let letter = chars.next()?;
    (letter.is_ascii_alphabetic() && chars.next()? == ':').then(|| letter.to_ascii_uppercase())
}

/// Indica si `path` está en una unidad remota mapeada, consultando Windows.
///
/// Solo debe usarse desde hilos de trabajo: nunca desde la UI.
#[cfg(windows)]
pub fn is_remote_drive(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    let mut root: Vec<u16> = path.as_os_str().encode_wide().collect();
    if root.last() != Some(&u16::from(b'\\')) {
        root.push(u16::from(b'\\'));
    }
    root.push(0);
    // SAFETY: `root` es una cadena UTF-16 terminada en nulo válida durante toda la llamada.
    let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
    drive_type == 4
}

#[cfg(not(windows))]
pub fn is_remote_drive(_path: &Path) -> bool {
    false
}

/// Ruta de red: UNC o una letra de unidad mapeada a un recurso remoto.
pub fn is_network_path(path: &Path, remote_drives: &HashSet<char>) -> bool {
    is_unc_path(path) || drive_letter(path).is_some_and(|letter| remote_drives.contains(&letter))
}

pub fn is_unc_server_root(path: &Path) -> bool {
    unc_parts(path).is_some_and(|parts| parts.len() == 1)
}

pub fn unc_server(path: &Path) -> Option<String> {
    unc_parts(path)?.first().cloned()
}

/// Componentes no vacíos de una ruta UNC, sin el prefijo `\\`.
pub fn unc_parts(path: &Path) -> Option<Vec<String>> {
    let text = path.to_str()?;
    let rest = text.trim().strip_prefix(r"\\")?;
    if rest.starts_with('?') || rest.starts_with('.') {
        return None;
    }
    let parts: Vec<String> = rest
        .trim_end_matches(['\\', '/'])
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    (!parts.is_empty()).then_some(parts)
}

/// Carpeta padre lógica. En UNC, `\\servidor\recurso` sube a `\\servidor`.
pub fn parent_path(path: &Path) -> Option<PathBuf> {
    if let Some(parts) = unc_parts(path) {
        if parts.len() <= 1 {
            return None;
        }
        return Some(PathBuf::from(format!(
            r"\\{}",
            parts[..parts.len() - 1].join("\\")
        )));
    }

    path.parent().map(Path::to_path_buf)
}

pub fn auth_request(path: &Path) -> Option<SmbAuthRequest> {
    let parts = unc_parts(path)?;
    let server = parts.first()?.clone();
    let remote = if parts.len() >= 2 {
        format!(r"\\{}\{}", server, parts[1])
    } else {
        format!(r"\\{}", server)
    };

    Some(SmbAuthRequest {
        server,
        remote,
        target: path.to_path_buf(),
    })
}

pub fn is_auth_status(status: u32) -> bool {
    AUTH_STATUS.contains(&status)
}

pub fn network_link_label(path: &Path) -> String {
    let Some(parts) = unc_parts(path) else {
        return path.display().to_string();
    };

    match parts.len() {
        0 => path.display().to_string(),
        1 => format!(r"\\{}", parts[0]),
        2 => parts[1].clone(),
        _ => parts.last().cloned().unwrap_or_default(),
    }
}

pub fn win32_error_message(status: u32) -> String {
    let reason = match status {
        5 => "Acceso denegado. Comprueba el usuario y la contraseña.",
        53 => "No se encontró la ruta de red. Comprueba el servidor o el recurso.",
        67 => "El nombre del recurso de red no es válido.",
        86 => "La contraseña no es válida.",
        1219 => {
            "Hay credenciales en conflicto para este servidor. Usa otro usuario o cierra la conexión existente."
        }
        1231 => "El recurso de red no está disponible.",
        1311 => "No hay un servidor de inicio de sesión disponible.",
        1326 => "Error de inicio de sesión: el usuario o la contraseña no son correctos.",
        1909 => "La cuenta está bloqueada.",
        _ => "No se pudo conectar al recurso de red.",
    };

    format!("{reason} (código {status}).")
}

#[cfg(windows)]
pub fn list_shares(server: &str) -> Result<Vec<ShareInfo>, NetworkFailure> {
    use std::ptr;
    use std::slice;

    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        MAX_PREFERRED_LENGTH, NetApiBufferFree,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_MASK,
    };

    struct NetApiBufferGuard(*mut u8);

    impl Drop for NetApiBufferGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` fue asignado por `NetShareEnum` y es propiedad exclusiva de esta guarda.
                unsafe {
                    NetApiBufferFree(self.0.cast());
                }
            }
        }
    }

    let server_name = if server.starts_with(r"\\") {
        server.to_owned()
    } else {
        format!(r"\\{server}")
    };
    let server_wide = wide_null(&server_name);

    let mut shares = Vec::new();
    let mut resume = 0u32;
    loop {
        let mut buffer: *mut u8 = ptr::null_mut();
        let mut entries_read = 0u32;
        let mut total_entries = 0u32;

        // SAFETY: `server_wide` es UTF-16 terminado en nulo y todos los punteros de salida son válidos en pila.
        let status = unsafe {
            NetShareEnum(
                server_wide.as_ptr(),
                1,
                &mut buffer,
                MAX_PREFERRED_LENGTH,
                &mut entries_read,
                &mut total_entries,
                &mut resume,
            )
        };
        let _buffer_guard = NetApiBufferGuard(buffer);

        if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
            return Err(NetworkFailure::with_status(status));
        }

        if !buffer.is_null() {
            // SAFETY: Con nivel 1 y `status` exitoso, `NetShareEnum` garantiza un array de `entries_read`
            // elementos `SHARE_INFO_1` alineados dentro de `buffer` hasta que `_buffer_guard` se libere.
            let entries = unsafe {
                slice::from_raw_parts(buffer.cast::<SHARE_INFO_1>(), entries_read as usize)
            };
            for entry in entries {
                if entry.shi1_type & STYPE_MASK != STYPE_DISKTREE {
                    continue;
                }
                // SAFETY: `shi1_netname` es un puntero UTF-16 terminado en nulo (o nulo) perteneciente a `buffer`.
                let name = unsafe { wide_ptr_to_string(entry.shi1_netname) };
                if !name.is_empty() {
                    shares.push(ShareInfo { name });
                }
            }
        }

        if status == ERROR_MORE_DATA && entries_read > 0 {
            continue;
        }
        break;
    }

    shares.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
    });
    shares.dedup_by(|left, right| left.name.eq_ignore_ascii_case(&right.name));

    Ok(shares)
}

#[cfg(not(windows))]
pub fn list_shares(_server: &str) -> Result<Vec<ShareInfo>, NetworkFailure> {
    Err(NetworkFailure {
        message: "La enumeración de recursos compartidos solo está disponible en Windows."
            .to_owned(),
        status: None,
    })
}

/// Crea una sesión SMB con `WNetAddConnection2W` en el hilo que llama.
#[cfg(windows)]
pub fn connect_share(
    remote: &str,
    user: &str,
    password: &str,
    remember: bool,
) -> Result<(), NetworkFailure> {
    use windows_sys::Win32::NetworkManagement::WNet::{
        CONNECT_UPDATE_PROFILE, NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection2W,
    };

    use zeroize::Zeroize;

    let mut remote_wide = wide_null(remote.trim_end_matches(['\\', '/']));
    let mut user_wide = (!user.trim().is_empty()).then(|| wide_null(user.trim()));
    let mut password_wide = user_wide.as_ref().map(|_| wide_null(password));

    let resource = NETRESOURCEW {
        dwType: RESOURCETYPE_DISK,
        lpRemoteName: remote_wide.as_mut_ptr(),
        ..NETRESOURCEW::default()
    };

    let user_ptr = user_wide
        .as_ref()
        .map_or(std::ptr::null(), |value| value.as_ptr());
    let password_ptr = password_wide
        .as_ref()
        .map_or(std::ptr::null(), |value| value.as_ptr());
    let flags = if remember { CONNECT_UPDATE_PROFILE } else { 0 };

    // SAFETY: `resource`, `password_ptr` y `user_ptr` apuntan a buffers UTF-16 terminados en nulo
    // válidos durante toda la llamada a `WNetAddConnection2W`.
    let status = unsafe { WNetAddConnection2W(&resource, password_ptr, user_ptr, flags) };
    if let Some(password) = password_wide.as_mut() {
        password.zeroize();
    }
    if let Some(user) = user_wide.as_mut() {
        user.zeroize();
    }
    if status == 0 {
        Ok(())
    } else {
        Err(NetworkFailure::with_status(status))
    }
}

#[cfg(not(windows))]
pub fn connect_share(
    _remote: &str,
    _user: &str,
    _password: &str,
    _remember: bool,
) -> Result<(), NetworkFailure> {
    Err(NetworkFailure {
        message: "Las conexiones SMB solo están disponibles en Windows.".to_owned(),
        status: None,
    })
}

#[cfg(windows)]
fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
unsafe fn wide_ptr_to_string(pointer: *const u16) -> String {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    if pointer.is_null() {
        return String::new();
    }

    let mut length = 0usize;
    // SAFETY: El llamador garantiza que `pointer` apunta a una cadena UTF-16 terminada en nulo.
    while unsafe { *pointer.add(length) } != 0 {
        length += 1;
    }
    if length == 0 {
        return String::new();
    }

    // SAFETY: Se ha verificado que hay `length` unidades `u16` legibles antes del terminador nulo.
    let units = unsafe { std::slice::from_raw_parts(pointer, length) };
    OsString::from_wide(units).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_paths_include_unc_and_mapped_drives() {
        let remote: HashSet<char> = ['Y', 'Z'].into_iter().collect();

        assert!(is_network_path(Path::new(r"\\servidor\recurso"), &remote));
        assert!(is_network_path(Path::new(r"Y:\carpeta"), &remote));
        assert!(is_network_path(Path::new(r"z:\archivo.txt"), &remote));
        assert!(!is_network_path(Path::new(r"C:\Windows"), &remote));
        assert!(!is_network_path(Path::new(r"D:\datos"), &remote));
    }

    #[test]
    fn smb_urls_are_normalized_to_unc() {
        assert_eq!(
            normalize_path_input("smb://servidor/recurso"),
            r"\\servidor\recurso"
        );
        assert_eq!(
            normalize_path_input("SMB://servidor/recurso/carpeta/"),
            r"\\servidor\recurso\carpeta"
        );
        assert_eq!(normalize_path_input("smb://servidor"), r"\\servidor");
        assert_eq!(
            normalize_path_input("//servidor/recurso"),
            r"\\servidor\recurso"
        );
        assert_eq!(
            normalize_path_input(r"\\servidor\recurso"),
            r"\\servidor\recurso"
        );
        assert_eq!(normalize_path_input(r"C:\Users"), r"C:\Users");
    }

    #[test]
    fn unc_parts_and_parents_work_for_server_and_share_roots() {
        let server = Path::new(r"\\servidor");
        let share = Path::new(r"\\servidor\recurso");
        let folder = Path::new(r"\\servidor\recurso\carpeta");

        assert_eq!(unc_parts(server).unwrap(), ["servidor"]);
        assert_eq!(
            unc_parts(folder).unwrap(),
            ["servidor", "recurso", "carpeta"]
        );
        assert!(is_unc_server_root(server));
        assert!(!is_unc_server_root(share));
        assert_eq!(parent_path(share), Some(server.to_path_buf()));
        assert_eq!(parent_path(folder), Some(share.to_path_buf()));
        assert_eq!(parent_path(server), None);
        assert_eq!(
            parent_path(Path::new(r"C:\Users")),
            Some(PathBuf::from(r"C:\"))
        );
    }

    #[test]
    fn auth_requests_target_the_share_or_server() {
        let request = auth_request(Path::new(r"\\servidor\recurso\carpeta")).unwrap();
        assert_eq!(request.server, "servidor");
        assert_eq!(request.remote, r"\\servidor\recurso");
        assert_eq!(request.target, PathBuf::from(r"\\servidor\recurso\carpeta"));

        let request = auth_request(Path::new(r"\\servidor")).unwrap();
        assert_eq!(request.remote, r"\\servidor");
    }

    #[test]
    fn auth_statuses_include_windows_logon_errors() {
        for status in AUTH_STATUS {
            assert!(is_auth_status(status));
        }
        assert!(!is_auth_status(53));
        assert!(!is_auth_status(1231));
    }

    #[test]
    fn device_paths_are_not_treated_as_unc() {
        assert!(!is_unc_path(Path::new(r"\\?\C:\Users")));
        assert!(!is_unc_path(Path::new(r"\\.\C:")));
        assert!(!is_unc_path(Path::new(r"C:\Users")));
    }

    #[test]
    #[ignore = "prueba manual contra un servidor SMB local"]
    fn enumerates_local_shares() {
        let shares = list_shares("localhost").expect("enumerar recursos locales");
        println!("{shares:#?}");
        assert!(!shares.is_empty());
    }

    #[test]
    fn link_labels_prefer_the_share_name() {
        assert_eq!(
            network_link_label(Path::new(r"\\servidor\recurso")),
            "recurso"
        );
        assert_eq!(
            network_link_label(Path::new(r"\\servidor\recurso\carpeta")),
            "carpeta"
        );
        assert_eq!(network_link_label(Path::new(r"\\servidor")), r"\\servidor");
    }
}
