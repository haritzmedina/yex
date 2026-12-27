//! Utilidades compartidas por varios módulos.

use std::env;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local};

/// Clave de comparación de rutas de Windows: elimina separadores finales.
pub fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_owned()
}

/// Elimina el prefijo extendido `\\?\` o `\\?\UNC\` para mostrar rutas limpias
/// en la interfaz, independientemente de su longitud.
pub fn strip_extended_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };

    if rest
        .as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"UNC\\"))
    {
        return PathBuf::from(format!(r"\\{}", &rest[4..]));
    }

    if matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
        return PathBuf::from(rest);
    }

    path.to_path_buf()
}

/// Convierte una ruta para las API del sistema de archivos. En Windows añade
/// el prefijo extendido `\\?\` (o `\\?\UNC\`) a las rutas absolutas largas que
/// aún no lo tengan.
#[cfg(windows)]
pub fn to_fs_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::borrow::Cow;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const LONG_PATH_THRESHOLD: usize = 248;
    const BACKSLASH: u16 = b'\\' as u16;
    const SLASH: u16 = b'/' as u16;
    const BACKSLASH_BACKSLASH: [u16; 2] = [BACKSLASH, BACKSLASH];

    if !path.is_absolute() {
        return Cow::Borrowed(path);
    }

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let is_extended = wide.starts_with(&[BACKSLASH, BACKSLASH, u16::from(b'?'), BACKSLASH])
        || wide.starts_with(&[BACKSLASH, BACKSLASH, u16::from(b'.'), BACKSLASH]);
    if is_extended || wide.len() < LONG_PATH_THRESHOLD {
        return Cow::Borrowed(path);
    }

    let normalized: Vec<u16> = wide
        .into_iter()
        .map(|unit| if unit == SLASH { BACKSLASH } else { unit })
        .collect();
    let is_unc = normalized.starts_with(&BACKSLASH_BACKSLASH);
    let prefix: Vec<u16> = if is_unc {
        r"\\?\UNC\".encode_utf16().collect()
    } else {
        r"\\?\".encode_utf16().collect()
    };
    let body = if is_unc {
        &normalized[2..]
    } else {
        &normalized[..]
    };

    let mut out = Vec::with_capacity(prefix.len() + body.len());
    out.extend_from_slice(&prefix);
    out.extend_from_slice(body);
    Cow::Owned(PathBuf::from(OsString::from_wide(&out)))
}

#[cfg(not(windows))]
pub fn to_fs_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    std::borrow::Cow::Borrowed(path)
}

/// Compara rutas sin distinguir mayúsculas ni separadores finales.
pub fn same_path(left: &Path, right: &Path) -> bool {
    path_key(left).eq_ignore_ascii_case(&path_key(right))
}

/// Indica si dos rutas pertenecen a la misma unidad o recurso de red.
pub fn same_volume(left: &Path, right: &Path) -> bool {
    match (left.components().next(), right.components().next()) {
        (Some(std::path::Component::Prefix(left)), Some(std::path::Component::Prefix(right))) => {
            left.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
        }
        _ => false,
    }
}

/// Carpeta personal del usuario, con `USERPROFILE` como respaldo.
pub fn user_home() -> Option<PathBuf> {
    crate::shell::known_home_dir()
        .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty())
}

/// Formatea un tamaño binario con la unidad más adecuada.
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < MB {
        format!("{:.1} KB", value / KB)
    } else if value < GB {
        format!("{:.1} MB", value / MB)
    } else if value < TB {
        format!("{:.1} GB", value / GB)
    } else {
        format!("{:.1} TB", value / TB)
    }
}

/// Formatea un entero con separadores de miles usando punto (`46.515.567`).
pub fn format_bytes_thousands(bytes: u64) -> String {
    let digits = bytes.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

pub fn format_optional_datetime(value: Option<SystemTime>) -> String {
    value
        .map(|time| {
            let local: DateTime<Local> = DateTime::from(time);
            local.format("%d/%m/%Y %H:%M").to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

pub fn format_full_datetime(value: Option<SystemTime>) -> String {
    value
        .map(|time| {
            let local: DateTime<Local> = DateTime::from(time);
            local.format("%d/%m/%Y %H:%M:%S").to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

pub fn format_modified(modified: Option<SystemTime>) -> String {
    format_optional_datetime(modified)
}

pub fn paths_as_text(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join("\r\n")
}

pub fn path_is_within(path: &Path, root: &Path) -> bool {
    let path = path_key(path).to_lowercase();
    let root = path_key(root).to_lowercase();

    path == root || path.starts_with(&(root.clone() + "\\")) || path.starts_with(&(root + "/"))
}

/// Sugiere un nombre único en memoria (comparación sin distinguir mayúsculas)
/// contra `existing_names_lower`:
/// - Archivo: `notas.txt` -> `notas2.txt` -> `notas3.txt`
/// - Carpeta: `Nueva carpeta` -> `Nueva carpeta 2` -> `Nueva carpeta 3`
pub fn suggest_unique_name(
    default_name: &str,
    is_dir: bool,
    existing_names_lower: &std::collections::HashSet<String>,
) -> String {
    if !existing_names_lower.contains(&default_name.to_lowercase()) {
        return default_name.to_owned();
    }

    if is_dir {
        for n in 2u32.. {
            let candidate = format!("{default_name} {n}");
            if !existing_names_lower.contains(&candidate.to_lowercase()) {
                return candidate;
            }
        }
    } else {
        let (stem, ext) = match default_name.rfind('.') {
            Some(dot) if dot > 0 && dot + 1 < default_name.len() => {
                (&default_name[..dot], Some(&default_name[dot + 1..]))
            }
            _ => (default_name, None),
        };
        for n in 2u32.. {
            let candidate = match ext {
                Some(ext) => format!("{stem}{n}.{ext}"),
                None => format!("{stem}{n}"),
            };
            if !existing_names_lower.contains(&candidate.to_lowercase()) {
                return candidate;
            }
        }
    }

    default_name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_ignore_case_and_trailing_separators() {
        assert!(same_path(
            Path::new(r"C:\Users\Demo\Carpeta\"),
            Path::new(r"c:\users\demo\carpeta")
        ));
        assert!(!same_path(Path::new(r"C:\A"), Path::new(r"C:\B")));
        assert_eq!(path_key(Path::new(r"C:\A\")), r"C:\A");
    }

    #[test]
    fn size_formats_use_binary_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes_thousands(0), "0");
        assert_eq!(format_bytes_thousands(999), "999");
        assert_eq!(format_bytes_thousands(1_000), "1.000");
        assert_eq!(format_bytes_thousands(46_515_567), "46.515.567");
    }

    #[test]
    fn volume_comparison_is_case_insensitive_and_prefix_based() {
        assert!(same_volume(
            Path::new(r"C:\Users\Demo\a.txt"),
            Path::new(r"c:\Users\Demo\destino")
        ));
        assert!(!same_volume(Path::new(r"C:\a"), Path::new(r"D:\b")));
        assert!(!same_volume(Path::new(r"relativo\a"), Path::new(r"C:\b")));
    }

    #[test]
    fn strip_extended_prefix_cleans_local_and_unc_paths() {
        assert_eq!(
            strip_extended_prefix(Path::new(r"\\?\C:\Users\Demo\a.txt")),
            PathBuf::from(r"C:\Users\Demo\a.txt")
        );
        assert_eq!(
            strip_extended_prefix(Path::new(r"\\?\UNC\servidor\share\a.txt")),
            PathBuf::from(r"\\servidor\share\a.txt")
        );
        assert_eq!(
            strip_extended_prefix(Path::new(r"C:\Users\Demo\normal.txt")),
            PathBuf::from(r"C:\Users\Demo\normal.txt")
        );

        let long_clean = PathBuf::from(format!(r"C:\{}", "x".repeat(300)));
        let long_extended = PathBuf::from(format!(r"\\?\{}", long_clean.display()));
        assert_eq!(strip_extended_prefix(&long_extended), long_clean);
    }

    #[cfg(windows)]
    #[test]
    fn to_fs_path_prefixes_only_long_absolute_paths() {
        use std::borrow::Cow;

        let short = Path::new(r"C:\Users\Demo\a.txt");
        assert!(matches!(to_fs_path(short), Cow::Borrowed(_)));

        let long_relative = PathBuf::from("a".repeat(300));
        assert!(matches!(to_fs_path(&long_relative), Cow::Borrowed(_)));

        let long_local = PathBuf::from(format!(r"C:\{}", "a".repeat(260)));
        let extended = to_fs_path(&long_local);
        assert!(matches!(&extended, Cow::Owned(_)));
        assert_eq!(
            extended.as_ref(),
            Path::new(&format!(r"\\?\{}", long_local.display()))
        );

        let long_slash = PathBuf::from(format!("C:/{}", "b".repeat(260)));
        assert_eq!(
            to_fs_path(&long_slash).as_ref(),
            Path::new(&format!(r"\\?\C:\{}", "b".repeat(260)))
        );

        let long_unc = PathBuf::from(format!(r"\\server\share\{}", "c".repeat(260)));
        assert_eq!(
            to_fs_path(&long_unc).as_ref(),
            Path::new(&format!(r"\\?\UNC\server\share\{}", "c".repeat(260)))
        );

        let already_extended = PathBuf::from(format!(r"\\?\C:\{}", "d".repeat(260)));
        assert!(matches!(to_fs_path(&already_extended), Cow::Borrowed(_)));

        let device = PathBuf::from(format!(r"\\.\C:\{}", "e".repeat(260)));
        assert!(matches!(to_fs_path(&device), Cow::Borrowed(_)));
    }

    #[test]
    fn suggests_incremental_unique_names_case_insensitively() {
        let mut existing: std::collections::HashSet<String> = std::collections::HashSet::new();
        assert_eq!(suggest_unique_name("notas.txt", false, &existing), "notas.txt");

        existing.insert("notas.txt".to_owned());
        assert_eq!(suggest_unique_name("Notas.TXT", false, &existing), "Notas2.TXT");
        assert_eq!(suggest_unique_name("notas.txt", false, &existing), "notas2.txt");

        existing.insert("notas2.txt".to_owned());
        assert_eq!(suggest_unique_name("notas.txt", false, &existing), "notas3.txt");

        existing.insert("nueva carpeta".to_owned());
        assert_eq!(
            suggest_unique_name("Nueva carpeta", true, &existing),
            "Nueva carpeta 2"
        );
        existing.insert("nueva carpeta 2".to_owned());
        assert_eq!(
            suggest_unique_name("Nueva carpeta", true, &existing),
            "Nueva carpeta 3"
        );
    }
}
