//! Motor de renombrado masivo con vista previa en tiempo real, detección de
//! conflictos y ejecución segura de cadenas de renombrado en hilo worker.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui;

use crate::fs_ops::{self, FsMessage};
use crate::util::same_path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BulkRenameOptions {
    pub(crate) base_name: String,
    pub(crate) include_extension: bool,
    pub(crate) find: String,
    pub(crate) replace: String,
    pub(crate) case_sensitive: bool,
    pub(crate) prefix: String,
    pub(crate) suffix: String,
    pub(crate) start_number: u32,
    /// `1` -> `1`, `2` -> `01`, `3` -> `001`
    pub(crate) zero_padding: u8,
}

impl Default for BulkRenameOptions {
    fn default() -> Self {
        Self {
            base_name: String::new(),
            include_extension: false,
            find: String::new(),
            replace: String::new(),
            case_sensitive: false,
            prefix: String::new(),
            suffix: String::new(),
            start_number: 1,
            zero_padding: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BulkRenameConflict {
    InvalidName,
    DuplicateTarget,
    AlreadyExists,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BulkRenameStatus {
    Unchanged,
    Changed,
    Conflict(BulkRenameConflict),
}

#[derive(Clone, Debug)]
pub(crate) struct BulkRenamePreviewRow {
    pub(crate) original_path: PathBuf,
    pub(crate) original_name: String,
    pub(crate) new_name: String,
    pub(crate) new_path: PathBuf,
    pub(crate) status: BulkRenameStatus,
}

#[derive(Clone, Debug)]
pub(crate) struct BulkRenameSource {
    pub(crate) path: PathBuf,
    pub(crate) is_dir: bool,
}

/// Calcula la vista previa completa en memoria (0 I/O) usando `existing_names_lower`
/// de la carpeta actual para detectar colisiones con archivos no seleccionados.
pub(crate) fn compute_preview(
    sources: &[BulkRenameSource],
    options: &BulkRenameOptions,
    existing_names_lower: &HashSet<String>,
) -> Vec<BulkRenamePreviewRow> {
    let selected_lower: HashSet<String> = sources
        .iter()
        .filter_map(|src| {
            src.path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
        })
        .collect();

    let mut rows: Vec<BulkRenamePreviewRow> = Vec::with_capacity(sources.len());
    let mut target_counts: HashMap<String, usize> = HashMap::with_capacity(sources.len());

    for (idx, src) in sources.iter().enumerate() {
        let original_name = src
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let new_name = compute_single_name(&original_name, src.is_dir, idx, options);
        let new_path = src
            .path
            .parent()
            .map(|parent| parent.join(&new_name))
            .unwrap_or_else(|| PathBuf::from(&new_name));

        let lower = new_name.to_lowercase();
        *target_counts.entry(lower).or_insert(0) += 1;

        rows.push(BulkRenamePreviewRow {
            original_path: src.path.clone(),
            original_name,
            new_name,
            new_path,
            status: BulkRenameStatus::Unchanged,
        });
    }

    for row in &mut rows {
        if row.new_name == row.original_name {
            row.status = BulkRenameStatus::Unchanged;
            continue;
        }
        if fs_ops::validate_entry_name(&row.new_name).is_err() {
            row.status = BulkRenameStatus::Conflict(BulkRenameConflict::InvalidName);
            continue;
        }
        let target_lower = row.new_name.to_lowercase();
        if target_counts.get(&target_lower).copied().unwrap_or(0) > 1 {
            row.status = BulkRenameStatus::Conflict(BulkRenameConflict::DuplicateTarget);
            continue;
        }
        let collides_external =
            existing_names_lower.contains(&target_lower) && !selected_lower.contains(&target_lower);
        if collides_external {
            row.status = BulkRenameStatus::Conflict(BulkRenameConflict::AlreadyExists);
            continue;
        }
        row.status = BulkRenameStatus::Changed;
    }

    rows
}

fn compute_single_name(
    original_name: &str,
    is_dir: bool,
    index: usize,
    options: &BulkRenameOptions,
) -> String {
    let (orig_stem, orig_ext) = if is_dir || options.include_extension {
        (original_name, "")
    } else {
        split_stem_ext(original_name)
    };

    let number = options.start_number.saturating_add(index as u32);
    let formatted_num = match options.zero_padding {
        2 => format!("{number:02}"),
        3 => format!("{number:03}"),
        _ => format!("{number}"),
    };

    let base_trimmed = options.base_name.trim();
    let mut working = if !base_trimmed.is_empty() {
        // Modo simple estilo Windows Explorer: `Vacaciones (1).jpg`, `Vacaciones (2).jpg`...
        format!("{base_trimmed} ({formatted_num})")
    } else {
        orig_stem.to_owned()
    };

    if !options.find.is_empty() {
        working = replace_text(&working, &options.find, &options.replace, options.case_sensitive);
    }

    if !options.prefix.is_empty() {
        working.insert_str(0, &options.prefix);
    }
    if !options.suffix.is_empty() {
        working.push_str(&options.suffix);
    }

    if !orig_ext.is_empty() {
        format!("{working}.{orig_ext}")
    } else {
        working
    }
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => (&name[..dot], &name[dot + 1..]),
        _ => (name, ""),
    }
}

fn replace_text(input: &str, find: &str, replace: &str, case_sensitive: bool) -> String {
    if find.is_empty() {
        return input.to_owned();
    }
    if case_sensitive {
        return input.replace(find, replace);
    }

    let input_lower = input.to_lowercase();
    let find_lower = find.to_lowercase();
    if find_lower.is_empty() {
        return input.to_owned();
    }

    // Mapeo seguro por caracteres para evitar cortes UTF-8 cuando cambia la longitud al pasar a minúsculas.
    let orig_chars: Vec<char> = input.chars().collect();
    let find_chars: Vec<char> = find_lower.chars().collect();
    if find_chars.len() > orig_chars.len() {
        return input.to_owned();
    }

    let _ = input_lower;
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < orig_chars.len() {
        if i + find_chars.len() <= orig_chars.len() {
            let matches = (0..find_chars.len()).all(|offset| {
                orig_chars[i + offset]
                    .to_lowercase()
                    .eq(find_chars[offset].to_lowercase())
            });
            if matches {
                out.push_str(replace);
                i += find_chars.len();
                continue;
            }
        }
        out.push(orig_chars[i]);
        i += 1;
    }
    out
}

/// Ejecuta un lote de renombrados `(origen, destino)` en dos fases cuando algún
/// destino coincide con otro origen (renombrados encadenados o intercambiados).
/// Devuelve los pares efectivamente renombrados `(origen, destino)`.
pub(crate) fn execute_batch_rename(
    pairs: &[(PathBuf, PathBuf)],
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let effective: Vec<(PathBuf, PathBuf)> = pairs
        .iter()
        .filter(|(from, to)| from != to)
        .cloned()
        .collect();
    if effective.is_empty() {
        return Ok(Vec::new());
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();

    // Fase 1: mover cada elemento a un nombre temporal único en su misma carpeta.
    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(effective.len());
    for (idx, (from, to)) in effective.iter().enumerate() {
        let Some(parent) = from.parent() else {
            rollback_staged(&staged);
            return Err(format!("Ruta sin carpeta padre: {}", from.display()));
        };
        let temp_path = unique_temp_path(parent, pid, stamp, idx);
        if let Err(err) = fs::rename(from, &temp_path) {
            rollback_staged(&staged);
            return Err(format!(
                "No se pudo renombrar «{}»: {err}",
                from.display()
            ));
        }
        staged.push((from.clone(), temp_path, to.clone()));
    }

    // Fase 2: mover desde los nombres temporales hacia los destinos finales.
    let mut completed: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(staged.len());
    for (idx, (from, temp, to)) in staged.iter().enumerate() {
        if let Err(err) = fs::rename(temp, to) {
            // Revertir lo ya movido a destino final y lo que sigue en temporal.
            for (done_from, done_to) in completed.iter().rev() {
                let _ = fs::rename(done_to, done_from);
            }
            for (rem_from, rem_temp, _) in staged[idx..].iter().rev() {
                let _ = fs::rename(rem_temp, rem_from);
            }
            return Err(format!(
                "No se pudo renombrar «{}» a «{}»: {err}",
                from.display(),
                to.display()
            ));
        }
        completed.push((from.clone(), to.clone()));
    }

    Ok(completed)
}

fn rollback_staged(staged: &[(PathBuf, PathBuf, PathBuf)]) {
    for (from, temp, _) in staged.iter().rev() {
        let _ = fs::rename(temp, from);
    }
}

fn unique_temp_path(parent: &Path, pid: u32, stamp: u128, idx: usize) -> PathBuf {
    for attempt in 0u32..1000 {
        let candidate = parent.join(format!(".yex-ren-{pid}-{stamp}-{idx}-{attempt}.tmp"));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!(".yex-ren-{pid}-{stamp}-{idx}.tmp"))
}

pub(crate) fn spawn_batch_rename(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    pairs: Vec<(PathBuf, PathBuf)>,
) {
    thread::spawn(move || {
        let mut refresh_dirs: Vec<PathBuf> = Vec::new();
        for (from, to) in &pairs {
            for p in [from, to] {
                if let Some(parent) = p.parent()
                    && !refresh_dirs.iter().any(|existing| same_path(existing, parent))
                {
                    refresh_dirs.push(parent.to_path_buf());
                }
            }
        }
        let result = execute_batch_rename(&pairs);
        let _ = tx.send(FsMessage::BatchRenamed {
            result,
            refresh_dirs,
        });
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::{UndoAction, execute_for_test};

    fn src(dir: &Path, name: &str) -> BulkRenameSource {
        BulkRenameSource {
            path: dir.join(name),
            is_dir: false,
        }
    }

    #[test]
    fn explorer_base_name_preserves_extensions_and_padding() {
        let dir = Path::new(r"C:\Fotos");
        let sources = vec![src(dir, "IMG_001.jpg"), src(dir, "IMG_002.png")];
        let existing: HashSet<String> = ["img_001.jpg", "img_002.png"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let opts = BulkRenameOptions {
            base_name: "Vacaciones".to_owned(),
            start_number: 1,
            zero_padding: 1,
            ..Default::default()
        };
        let rows = compute_preview(&sources, &opts, &existing);
        assert_eq!(rows[0].new_name, "Vacaciones (1).jpg");
        assert_eq!(rows[1].new_name, "Vacaciones (2).png");
        assert_eq!(rows[0].status, BulkRenameStatus::Changed);

        let padded = BulkRenameOptions {
            base_name: "Vacaciones".to_owned(),
            start_number: 5,
            zero_padding: 3,
            ..Default::default()
        };
        let rows = compute_preview(&sources, &padded, &existing);
        assert_eq!(rows[0].new_name, "Vacaciones (005).jpg");
        assert_eq!(rows[1].new_name, "Vacaciones (006).png");
    }

    #[test]
    fn find_replace_prefix_suffix_and_collision_detection() {
        let dir = Path::new(r"C:\Docs");
        let sources = vec![src(dir, "borrador_A.txt"), src(dir, "borrador_B.txt")];
        let existing: HashSet<String> = ["borrador_a.txt", "borrador_b.txt", "final_a.txt"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let opts = BulkRenameOptions {
            find: "BORRADOR_".to_owned(),
            replace: "final_".to_owned(),
            case_sensitive: false,
            ..Default::default()
        };
        let rows = compute_preview(&sources, &opts, &existing);
        assert_eq!(rows[0].new_name, "final_A.txt");
        assert_eq!(
            rows[0].status,
            BulkRenameStatus::Conflict(BulkRenameConflict::AlreadyExists)
        );
        assert_eq!(rows[1].new_name, "final_B.txt");
        assert_eq!(rows[1].status, BulkRenameStatus::Changed);

        let prefixed = BulkRenameOptions {
            prefix: "2026_".to_owned(),
            suffix: "_v2".to_owned(),
            ..Default::default()
        };
        let rows = compute_preview(&sources, &prefixed, &existing);
        assert_eq!(rows[0].new_name, "2026_borrador_A_v2.txt");
        assert_eq!(rows[1].new_name, "2026_borrador_B_v2.txt");
    }

    #[test]
    fn chained_batch_rename_and_single_step_undo_work_without_overwriting() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("yex-bulkr-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        let c = dir.join("c.txt");
        fs::write(&a, b"A").expect("a");
        fs::write(&b, b"B").expect("b");

        // Renombrado encadenado: a.txt -> b.txt, b.txt -> c.txt
        let pairs = vec![(a.clone(), b.clone()), (b.clone(), c.clone())];
        let done = execute_batch_rename(&pairs).expect("batch rename");
        assert_eq!(done.len(), 2);
        assert!(!a.exists());
        assert_eq!(fs::read(&b).expect("read b"), b"A");
        assert_eq!(fs::read(&c).expect("read c"), b"B");

        // Un único Ctrl+Z restaura ambos en orden seguro
        let outcome = execute_for_test(UndoAction::BatchRename { pairs: done });
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert_eq!(fs::read(&a).expect("read a"), b"A");
        assert_eq!(fs::read(&b).expect("read b"), b"B");
        assert!(!c.exists());

        fs::remove_dir_all(dir).ok();
    }
}
