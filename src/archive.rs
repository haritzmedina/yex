//! Navegador virtual de archivos `.zip` en memoria.
//!
//! Toda lectura, extracción y previsualización se ejecuta en hilos de trabajo
//! efímeros (0 I/O en el hilo de UI y 0% CPU en reposo).

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{ Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{LocalResult, TimeZone, Utc};
use eframe::egui;
use zip::ZipArchive;

use crate::native_clipboard;
use crate::preview::{self, PreviewContent, PreviewData, PreviewMessage};
use crate::util::format_size;

pub(crate) const PREVIEW_ARCHIVE_MAX_BYTES: u64 = 10 * 1024 * 1024;
const PREVIEW_TEXT_LIMIT: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct ArchiveRawEntry {
    pub(crate) inner_path: String,
    pub(crate) is_dir: bool,
    pub(crate) size: u64,
    pub(crate) compressed_size: u64,
    pub(crate) modified: Option<SystemTime>,
}

#[derive(Clone, Debug)]
pub(crate) struct ArchiveIndex {
    pub(crate) archive_path: PathBuf,
    pub(crate) entries: Vec<ArchiveRawEntry>,
}

#[derive(Clone, Debug)]
pub(crate) struct ArchiveEntry {
    pub(crate) name: String,
    pub(crate) name_lower: String,
    pub(crate) inner_path: String,
    /// Ruta virtual sintética usada como clave estable de selección.
    pub(crate) virtual_path: PathBuf,
    pub(crate) is_dir: bool,
    pub(crate) size: u64,
    pub(crate) compressed_size: u64,
    pub(crate) modified: Option<SystemTime>,
}

#[derive(Debug)]
pub(crate) enum ArchiveMessage {
    IndexLoaded {
        tab_id: u64,
        request_id: u64,
        archive_path: PathBuf,
        result: Result<Arc<ArchiveIndex>, String>,
    },
    Extracted {
        target_dir: PathBuf,
        count: usize,
        error: Option<String>,
    },
    Opened {
        error: Option<String>,
    },
    Copied {
        count: usize,
        error: Option<String>,
    },
}

pub(crate) fn is_zip_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

pub(crate) fn normalize_inner_path(raw: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    let replaced = raw.replace('\\', "/");
    for segment in replaced.split('/') {
        let trimmed = segment.trim();
        if trimmed.is_empty() || trimmed == "." {
            continue;
        }
        if trimmed == ".." {
            segments.pop();
            continue;
        }
        segments.push(trimmed);
    }
    segments.join("/")
}

pub(crate) fn parent_inner_path(inner_path: &str) -> Option<String> {
    let normalized = normalize_inner_path(inner_path);
    if normalized.is_empty() {
        return None;
    }
    match normalized.rsplit_once('/') {
        Some((parent, _)) => Some(parent.to_owned()),
        None => Some(String::new()),
    }
}

pub(crate) fn virtual_entry_path(archive_path: &Path, inner_path: &str) -> PathBuf {
    let normalized = normalize_inner_path(inner_path);
    if normalized.is_empty() {
        archive_path.to_path_buf()
    } else {
        let mut path = archive_path.to_path_buf();
        for segment in normalized.split('/') {
            path.push(segment);
        }
        path
    }
}

/// Construye la lista de elementos visibles dentro de `inner_path`, sintetizando
/// carpetas implícitas cuando el `.zip` no contiene entradas explícitas de directorio.
pub(crate) fn list_directory(index: &ArchiveIndex, inner_path: &str) -> Vec<ArchiveEntry> {
    let prefix = normalize_inner_path(inner_path);
    let prefix_slash = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };

    let mut dirs: BTreeMap<String, ArchiveEntry> = BTreeMap::new();
    let mut files: Vec<ArchiveEntry> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();

    for raw in &index.entries {
        let rest = if prefix_slash.is_empty() {
            raw.inner_path.as_str()
        } else if let Some(stripped) = raw.inner_path.strip_prefix(&prefix_slash) {
            stripped
        } else {
            continue;
        };

        if rest.is_empty() {
            continue;
        }

        if let Some((dir_name, _remainder)) = rest.split_once('/') {
            let dir_key = dir_name.to_lowercase();
            let dir_inner = if prefix.is_empty() {
                dir_name.to_owned()
            } else {
                format!("{prefix}/{dir_name}")
            };
            dirs.entry(dir_key).or_insert_with(|| ArchiveEntry {
                name: dir_name.to_owned(),
                name_lower: dir_name.to_lowercase(),
                virtual_path: virtual_entry_path(&index.archive_path, &dir_inner),
                inner_path: dir_inner,
                is_dir: true,
                size: 0,
                compressed_size: 0,
                modified: raw.modified,
            });
        } else if raw.is_dir {
            let dir_key = rest.to_lowercase();
            let dir_inner = if prefix.is_empty() {
                rest.to_owned()
            } else {
                format!("{prefix}/{rest}")
            };
            dirs.entry(dir_key)
                .and_modify(|existing| {
                    if existing.modified.is_none() {
                        existing.modified = raw.modified;
                    }
                })
                .or_insert_with(|| ArchiveEntry {
                    name: rest.to_owned(),
                    name_lower: rest.to_lowercase(),
                    virtual_path: virtual_entry_path(&index.archive_path, &dir_inner),
                    inner_path: dir_inner,
                    is_dir: true,
                    size: 0,
                    compressed_size: 0,
                    modified: raw.modified,
                });
        } else {
            let file_key = rest.to_lowercase();
            if seen_files.insert(file_key) {
                files.push(ArchiveEntry {
                    name: rest.to_owned(),
                    name_lower: rest.to_lowercase(),
                    virtual_path: virtual_entry_path(&index.archive_path, &raw.inner_path),
                    inner_path: raw.inner_path.clone(),
                    is_dir: false,
                    size: raw.size,
                    compressed_size: raw.compressed_size,
                    modified: raw.modified,
                });
            }
        }
    }

    let mut result: Vec<ArchiveEntry> = dirs.into_values().collect();
    result.extend(files);
    result
}

pub(crate) fn load_index(archive_path: &Path) -> Result<ArchiveIndex, String> {
    let file = File::open(archive_path)
        .map_err(|err| format!("No se pudo abrir «{}»: {err}", archive_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| format!("Archivo ZIP no válido «{}»: {err}", archive_path.display()))?;

    let mut entries = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(i) else {
            continue;
        };
        let normalized = normalize_inner_path(entry.name());
        if normalized.is_empty() {
            continue;
        }
        let is_dir = entry.is_dir() || entry.name().ends_with('/') || entry.name().ends_with('\\');
        entries.push(ArchiveRawEntry {
            inner_path: normalized,
            is_dir,
            size: entry.size(),
            compressed_size: entry.compressed_size(),
            modified: entry.last_modified().and_then(zip_datetime_to_system_time),
        });
    }

    Ok(ArchiveIndex {
        archive_path: archive_path.to_path_buf(),
        entries,
    })
}

pub(crate) fn spawn_load_index(
    ctx: egui::Context,
    tx: Sender<ArchiveMessage>,
    tab_id: u64,
    request_id: u64,
    archive_path: PathBuf,
) {
    thread::spawn(move || {
        let result = load_index(&archive_path).map(Arc::new);
        let _ = tx.send(ArchiveMessage::IndexLoaded {
            tab_id,
            request_id,
            archive_path,
            result,
        });
        ctx.request_repaint();
    });
}

pub(crate) fn spawn_open_entry(
    ctx: egui::Context,
    tx: Sender<ArchiveMessage>,
    archive_path: PathBuf,
    inner_path: String,
) {
    thread::spawn(move || {
        let result = extract_single_to_temp(&archive_path, &inner_path)
            .and_then(|extracted| crate::shell::open_path_native(&extracted));
        let _ = tx.send(ArchiveMessage::Opened {
            error: result.err(),
        });
        ctx.request_repaint();
    });
}

pub(crate) fn spawn_extract(
    ctx: egui::Context,
    tx: Sender<ArchiveMessage>,
    archive_path: PathBuf,
    selected_inner_paths: Option<Vec<String>>,
    target_dir: PathBuf,
) {
    thread::spawn(move || {
        let outcome = extract_entries(
            &archive_path,
            selected_inner_paths.as_deref(),
            &target_dir,
        );
        let msg = match outcome {
            Ok(count) => ArchiveMessage::Extracted {
                target_dir,
                count,
                error: None,
            },
            Err(error) => ArchiveMessage::Extracted {
                target_dir,
                count: 0,
                error: Some(error),
            },
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
}

pub(crate) fn spawn_copy_entries(
    ctx: egui::Context,
    tx: Sender<ArchiveMessage>,
    archive_path: PathBuf,
    inner_paths: Vec<String>,
) {
    thread::spawn(move || {
        let result = (|| -> Result<usize, String> {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let temp_root = std::env::temp_dir()
                .join("yex-preview")
                .join(format!("clip-{}-{stamp}", std::process::id()));
            fs::create_dir_all(&temp_root).map_err(|err| err.to_string())?;
            let count = extract_entries(&archive_path, Some(&inner_paths), &temp_root)?;
            let mut top_items: Vec<PathBuf> = Vec::new();
            for item in fs::read_dir(&temp_root)
                .map_err(|err| err.to_string())?
                .flatten()
            {
                top_items.push(item.path());
            }
            if top_items.is_empty() {
                return Err("No se encontraron elementos para copiar.".to_owned());
            }
            native_clipboard::set_file_list(&top_items, false)?;
            Ok(count)
        })();
        let msg = match result {
            Ok(count) => ArchiveMessage::Copied { count, error: None },
            Err(error) => ArchiveMessage::Copied {
                count: 0,
                error: Some(error),
            },
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
}

pub(crate) fn spawn_preview_entry(
    ctx: egui::Context,
    tx: Sender<PreviewMessage>,
    request_id: u64,
    archive_path: PathBuf,
    inner_path: String,
    virtual_path: PathBuf,
) {
    thread::spawn(move || {
        let result = load_preview_entry(&archive_path, &inner_path, &virtual_path);
        let _ = tx.send(PreviewMessage::Loaded {
            request_id,
            path: virtual_path,
            result,
        });
        ctx.request_repaint();
    });
}

fn load_preview_entry(
    archive_path: &Path,
    inner_path: &str,
    virtual_path: &Path,
) -> Result<PreviewData, String> {
    let target = normalize_inner_path(inner_path);
    let file = File::open(archive_path)
        .map_err(|err| format!("No se pudo abrir «{}»: {err}", archive_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| format!("Archivo ZIP no válido: {err}"))?;

    let mut found_idx = None;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i)
            && normalize_inner_path(entry.name()) == target
        {
            found_idx = Some(i);
            break;
        }
    }

    let Some(idx) = found_idx else {
        // Carpeta sintética dentro del ZIP.
        return Ok(PreviewData {
            path: virtual_path.to_path_buf(),
            size: 0,
            modified: None,
            is_dir: true,
            content: PreviewContent::Metadata,
        });
    };

    let entry = archive
        .by_index(idx)
        .map_err(|err| format!("No se pudo leer la entrada del ZIP: {err}"))?;
    let is_dir = entry.is_dir() || entry.name().ends_with('/');
    let size = entry.size();
    let modified = entry.last_modified().and_then(zip_datetime_to_system_time);
    let mut data = PreviewData {
        path: virtual_path.to_path_buf(),
        size: if is_dir { 0 } else { size },
        modified,
        is_dir,
        content: PreviewContent::Metadata,
    };

    if is_dir {
        return Ok(data);
    }

    let extension = virtual_path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if preview::is_image_extension(&extension) {
        if size > PREVIEW_ARCHIVE_MAX_BYTES {
            return Err(format!(
                "Archivo demasiado grande para previsualizar en memoria ({}).",
                format_size(size)
            ));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        entry
            .take(PREVIEW_ARCHIVE_MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("No se pudo leer la imagen del ZIP: {err}"))?;
        if bytes.len() as u64 > PREVIEW_ARCHIVE_MAX_BYTES {
            return Err("Archivo demasiado grande para previsualizar en memoria.".to_owned());
        }
        data.content = preview::decode_image_bytes(&bytes)?;
        return Ok(data);
    }

    if preview::is_binary_extension(&extension) {
        return Ok(data);
    }

    let mut bytes = Vec::with_capacity(PREVIEW_TEXT_LIMIT.min(size as usize));
    entry
        .take(PREVIEW_TEXT_LIMIT as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("No se pudo leer el archivo del ZIP: {err}"))?;
    let looks_binary = bytes.iter().take(8192).any(|byte| *byte == 0);
    if preview::is_text_extension(&extension) || !looks_binary {
        data.content = PreviewContent::Text {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            truncated: size > bytes.len() as u64,
        };
    }

    Ok(data)
}

fn extract_single_to_temp(archive_path: &Path, inner_path: &str) -> Result<PathBuf, String> {
    let target = normalize_inner_path(inner_path);
    let file = File::open(archive_path)
        .map_err(|err| format!("No se pudo abrir «{}»: {err}", archive_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| format!("Archivo ZIP no válido: {err}"))?;

    let mut found_idx = None;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i)
            && normalize_inner_path(entry.name()) == target
        {
            found_idx = Some(i);
            break;
        }
    }
    let idx = found_idx.ok_or_else(|| format!("No se encontró «{target}» dentro del ZIP."))?;
    let mut entry = archive
        .by_index(idx)
        .map_err(|err| format!("No se pudo extraer «{target}»: {err}"))?;

    let filename = target.rsplit('/').next().unwrap_or("archivo");
    let safe_name = sanitize_filename(filename);
    let hash = simple_hash(&format!("{}::{target}", archive_path.display()));
    let dir = std::env::temp_dir()
        .join("yex-preview")
        .join(format!("{hash:016x}"));
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let dest = dir.join(safe_name);
    let mut out = File::create(&dest).map_err(|err| err.to_string())?;
    io::copy(&mut entry, &mut out).map_err(|err| err.to_string())?;
    Ok(dest)
}

pub(crate) fn extract_entries(
    archive_path: &Path,
    selected_inner_paths: Option<&[String]>,
    target_dir: &Path,
) -> Result<usize, String> {
    fs::create_dir_all(target_dir)
        .map_err(|err| format!("No se pudo crear «{}»: {err}", target_dir.display()))?;

    let file = File::open(archive_path)
        .map_err(|err| format!("No se pudo abrir «{}»: {err}", archive_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| format!("Archivo ZIP no válido: {err}"))?;

    let normalized_filters: Option<Vec<String>> = selected_inner_paths.map(|list| {
        list.iter()
            .map(|p| normalize_inner_path(p))
            .filter(|p| !p.is_empty())
            .collect()
    });

    let mut extracted = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|err| format!("Error leyendo entrada del ZIP: {err}"))?;
        let normalized = normalize_inner_path(entry.name());
        if normalized.is_empty() {
            continue;
        }

        let relative = match &normalized_filters {
            None => normalized.clone(),
            Some(filters) => {
                let mut matched_rel: Option<String> = None;
                for filter in filters {
                    if normalized == *filter {
                        // Extrae el archivo o carpeta por su nombre base directamente en target_dir.
                        matched_rel = Some(
                            filter
                                .rsplit('/')
                                .next()
                                .unwrap_or(filter)
                                .to_owned(),
                        );
                        break;
                    }
                    let prefix = format!("{filter}/");
                    if let Some(sub) = normalized.strip_prefix(&prefix) {
                        let base = filter.rsplit('/').next().unwrap_or(filter);
                        matched_rel = Some(format!("{base}/{sub}"));
                        break;
                    }
                }
                let Some(rel) = matched_rel else {
                    continue;
                };
                rel
            }
        };

        let Some(out_path) = safe_join(target_dir, &relative) else {
            continue;
        };

        let is_dir = entry.is_dir() || entry.name().ends_with('/') || entry.name().ends_with('\\');
        if is_dir {
            fs::create_dir_all(&out_path).map_err(|err| err.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
            let mut out = File::options().write(true).create_new(true).open(&out_path)
                .map_err(|err| format!("{}: {err}", out_path.display()))?;
            if let Err(error) = io::copy(&mut entry, &mut out) {
                drop(out);
                let _ = fs::remove_file(&out_path);
                return Err(format!("{}: {error}", out_path.display()));
            }
            extracted += 1;
        }
    }

    Ok(extracted)
}

fn safe_join(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut out = base.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        if crate::fs_ops::validate_entry_name(segment).is_err() {
            return None;
        }
        out.push(segment);
    }
    Some(out)
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if cleaned.trim().is_empty() {
        "archivo".to_owned()
    } else {
        cleaned
    }
}

fn simple_hash(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        h ^= u64::from(*byte);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn zip_datetime_to_system_time(dt: zip::DateTime) -> Option<SystemTime> {
    let year = i32::from(dt.year());
    let month = u32::from(dt.month());
    let day = u32::from(dt.day());
    let hour = u32::from(dt.hour());
    let minute = u32::from(dt.minute());
    let second = u32::from(dt.second());
    match Utc.with_ymd_and_hms(year, month, day, hour, minute, second) {
        LocalResult::Single(utc) => {
            let secs = utc.timestamp();
            if secs >= 0 {
                Some(UNIX_EPOCH + Duration::from_secs(secs as u64))
            } else {
                UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn create_sample_zip(path: &Path) {
        let file = File::create(path).expect("crear zip temporal");
        let mut writer = zip::ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        // Archivo en la raíz
        writer.start_file("README.md", opts).expect("README");
        writer.write_all(b"# Hola ZIP\n").expect("write");

        // Archivos anidados SIN entradas explícitas de directorio para `src/` ni `src/ui/`
        writer.start_file("src/main.rs", opts).expect("main.rs");
        writer.write_all(b"fn main() {}\n").expect("write");

        writer.start_file("src/ui/mod.rs", opts).expect("mod.rs");
        writer.write_all(b"pub mod toolbar;\n").expect("write");

        // Carpeta vacía explícita
        writer.add_directory("empty_dir/", opts).expect("empty_dir");

        writer.finish().expect("finish zip");
    }

    #[test]
    fn lists_nested_and_implicit_directories_correctly() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("yex-zip-test-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let zip_path = dir.join("proyecto.zip");
        create_sample_zip(&zip_path);

        let index = load_index(&zip_path).expect("load_index");

        // Raíz: debe mostrar `empty_dir`, `src` (sintetizada) y `README.md`
        let root = list_directory(&index, "");
        let root_names: Vec<(&str, bool)> = root
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir))
            .collect();
        assert_eq!(
            root_names,
            vec![("empty_dir", true), ("src", true), ("README.md", false)]
        );

        // Subcarpeta `src`: debe mostrar `ui` (sintetizada) y `main.rs`
        let src = list_directory(&index, "src");
        let src_names: Vec<(&str, bool)> = src.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(src_names, vec![("ui", true), ("main.rs", false)]);

        // Subcarpeta `src/ui`: debe mostrar `mod.rs`
        let ui = list_directory(&index, "src/ui");
        assert_eq!(ui.len(), 1);
        assert_eq!(ui[0].name, "mod.rs");
        assert!(!ui[0].is_dir);

        // Carpeta vacía explícita
        let empty = list_directory(&index, "empty_dir");
        assert!(empty.is_empty());

        // Extracción selectiva de carpeta `src`
        let out_dir = dir.join("out");
        let count = extract_entries(&zip_path, Some(&["src".to_owned()]), &out_dir)
            .expect("extract src");
        assert_eq!(count, 2);
        assert!(out_dir.join("src").join("main.rs").is_file());
        assert!(out_dir.join("src").join("ui").join("mod.rs").is_file());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn normalizes_paths_and_computes_parent_levels() {
        assert_eq!(normalize_inner_path(r"\src\ui\mod.rs"), "src/ui/mod.rs");
        assert_eq!(normalize_inner_path("a/../b/./c.txt"), "b/c.txt");
        assert_eq!(parent_inner_path("src/ui"), Some("src".to_owned()));
        assert_eq!(parent_inner_path("src"), Some(String::new()));
        assert_eq!(parent_inner_path(""), None);
    }
}
