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
    dirs::home_dir()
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
