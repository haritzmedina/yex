//! Motor de renombrado masivo con dos modos excluyentes (Renombrar todos /
//! Buscar y reemplazar), vista previa en tiempo real, detección de conflictos
//! y ejecución segura de cadenas de renombrado en hilo worker.

use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui;

use crate::fs_ops::{self, FsMessage};
use crate::util::same_path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BulkRenameMode {
    #[default]
    RenameAll,
    FindReplace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BulkNumberFormat {
    /// `Nombre1` (`notas1.txt` / `notas01.txt`)
    Attached,
    /// `Nombre - 1` (`notas - 1.txt`)
    Dash,
    /// `Nombre (1)` (`notas (1).txt`)
    #[default]
    Parentheses,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BulkRenameOptions {
    pub(crate) mode: BulkRenameMode,
    pub(crate) base_name: String,
    pub(crate) number_format: BulkNumberFormat,
    pub(crate) start_number: u32,
    /// `1` -> `1`, `2` -> `01`, `3` -> `001`
    pub(crate) zero_padding: u8,
    pub(crate) find: String,
    pub(crate) replace: String,
    pub(crate) case_sensitive: bool,
}

impl Default for BulkRenameOptions {
    fn default() -> Self {
        Self {
            mode: BulkRenameMode::RenameAll,
            base_name: String::new(),
            number_format: BulkNumberFormat::Parentheses,
            start_number: 1,
            zero_padding: 1,
            find: String::new(),
            replace: String::new(),
            case_sensitive: false,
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
    // Las extensiones de archivo se preservan siempre; en carpetas se renombra el nombre completo.
    let (orig_stem, orig_ext) = if is_dir {
        (original_name, "")
    } else {
        split_stem_ext(original_name)
    };

    let working = match options.mode {
        BulkRenameMode::RenameAll => {
            let base_trimmed = options.base_name.trim();
            if base_trimmed.is_empty() {
                return original_name.to_owned();
            }
            let number = options.start_number.saturating_add(index as u32);
            let formatted_num = match options.zero_padding {
                2 => format!("{number:02}"),
                3 => format!("{number:03}"),
                _ => format!("{number}"),
            };
            match options.number_format {
                BulkNumberFormat::Attached => format!("{base_trimmed}{formatted_num}"),
                BulkNumberFormat::Dash => format!("{base_trimmed} - {formatted_num}"),
                BulkNumberFormat::Parentheses => format!("{base_trimmed} ({formatted_num})"),
            }
        }
        BulkRenameMode::FindReplace => {
            if options.find.is_empty() {
                return original_name.to_owned();
            }
            replace_text(
                orig_stem,
                &options.find,
                &options.replace,
                options.case_sensitive,
            )
        }
    };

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

    let find_lower = find.to_lowercase();
    if find_lower.is_empty() {
        return input.to_owned();
    }

    let orig_chars: Vec<char> = input.chars().collect();
    let find_chars: Vec<char> = find_lower.chars().collect();
    if find_chars.len() > orig_chars.len() {
        return input.to_owned();
    }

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
pub(crate) fn execute_batch_rename(
    pairs: &[(PathBuf, PathBuf)],
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    let mut staged = Vec::new();

    for (idx, (from, to)) in pairs.iter().filter(|(from, to)| from != to).enumerate() {
        let temp = from.with_file_name(format!(".yex-ren-{pid}-{stamp}-{idx}.tmp"));
        if let Err(error) = rename_without_replacing(from, &temp) {
            let mut message = format!("No se pudo renombrar «{}»: {error}", from.display());
            restore_staged(&staged, &mut message);
            return Err(message);
        }
        staged.push((from.clone(), temp, to.clone()));
    }

    for (idx, (from, temp, to)) in staged.iter().enumerate() {
        if let Err(error) = rename_without_replacing(temp, to) {
            let mut message = format!(
                "No se pudo renombrar «{}» a «{}»: {error}", from.display(), to.display()
            );
            // First free the original names held by destinations in a chain or cycle.
            for (_, done_temp, done_to) in staged[..idx].iter().rev() {
                restore_path(done_to, done_temp, &mut message);
            }
            restore_staged(&staged, &mut message);
            return Err(message);
        }
    }

    Ok(staged.into_iter().map(|(from, _, to)| (from, to)).collect())
}

fn restore_staged(staged: &[(PathBuf, PathBuf, PathBuf)], message: &mut String) {
    for (from, temp, _) in staged.iter().rev() {
        restore_path(temp, from, message);
    }
}

fn restore_path(current: &Path, original: &Path, message: &mut String) {
    if let Err(error) = rename_without_replacing(current, original) {
        use std::fmt::Write as _;
        let _ = write!(message, "\n{} → {}: {error}", current.display(), original.display());
    }
}

fn rename_without_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;

    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = wide(from);
    let to = wide(to);
    // SAFETY: `from` y `to` son cadenas UTF-16 terminadas en nulo válidas durante `MoveFileW`.
    let moved = unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) };
    if moved == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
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
    use crate::undo::{UndoAction, execute_undo_for_test};

    fn src(dir: &Path, name: &str) -> BulkRenameSource {
        BulkRenameSource {
            path: dir.join(name),
            is_dir: false,
        }
    }

    #[test]
    fn rename_all_supports_three_numbering_formats_and_padding() {
        let dir = Path::new(r"C:\Fotos");
        let sources = vec![
            src(dir, "IMG_001.jpg"),
            src(dir, "IMG_002.png"),
            BulkRenameSource {
                path: dir.join("Carpeta.v1"),
                is_dir: true,
            },
        ];
        let existing: HashSet<String> = ["img_001.jpg", "img_002.png", "carpeta.v1"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        // Formato `Nombre1`
        let attached = BulkRenameOptions {
            mode: BulkRenameMode::RenameAll,
            base_name: "notas".to_owned(),
            number_format: BulkNumberFormat::Attached,
            start_number: 1,
            zero_padding: 2,
            ..Default::default()
        };
        let rows = compute_preview(&sources, &attached, &existing);
        assert_eq!(rows[0].new_name, "notas01.jpg");
        assert_eq!(rows[1].new_name, "notas02.png");
        assert_eq!(rows[2].new_name, "notas03");

        // Formato `Nombre - 1`
        let dash = BulkRenameOptions {
            mode: BulkRenameMode::RenameAll,
            base_name: "notas".to_owned(),
            number_format: BulkNumberFormat::Dash,
            start_number: 1,
            zero_padding: 1,
            ..Default::default()
        };
        let rows = compute_preview(&sources, &dash, &existing);
        assert_eq!(rows[0].new_name, "notas - 1.jpg");
        assert_eq!(rows[1].new_name, "notas - 2.png");

        // Formato `Nombre (1)`
        let parens = BulkRenameOptions {
            mode: BulkRenameMode::RenameAll,
            base_name: "Vacaciones".to_owned(),
            number_format: BulkNumberFormat::Parentheses,
            start_number: 5,
            zero_padding: 3,
            ..Default::default()
        };
        let rows = compute_preview(&sources, &parens, &existing);
        assert_eq!(rows[0].new_name, "Vacaciones (005).jpg");
        assert_eq!(rows[1].new_name, "Vacaciones (006).png");
    }

    #[test]
    fn find_replace_mode_is_exclusive_and_detects_collisions() {
        let dir = Path::new(r"C:\Docs");
        let sources = vec![src(dir, "borrador_A.txt"), src(dir, "borrador_B.txt")];
        let existing: HashSet<String> = ["borrador_a.txt", "borrador_b.txt", "final_a.txt"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        // Aunque `base_name` tenga texto, en modo FindReplace se ignora por completo.
        let opts = BulkRenameOptions {
            mode: BulkRenameMode::FindReplace,
            base_name: "Ignorado".to_owned(),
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
    }

    #[test]
    fn failed_batch_restores_chain_and_preserves_a_new_destination() {
        let dir = std::env::temp_dir().join(format!("yex-rename-rollback-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        let c = dir.join("c");
        let occupied = dir.join("occupied");
        for (path, data) in [(&a, b"A"), (&b, b"B"), (&c, b"C"), (&occupied, b"D")] {
            fs::write(path, data).unwrap();
        }
        let result = execute_batch_rename(&[(a.clone(), b.clone()), (b.clone(), c.clone()),
            (c.clone(), occupied.clone())]);
        assert!(result.is_err());
        for (path, data) in [(&a, b"A"), (&b, b"B"), (&c, b"C"), (&occupied, b"D")] {
            assert_eq!(fs::read(path).unwrap(), data);
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        fs::remove_dir_all(dir).unwrap();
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

        let pairs = vec![(a.clone(), b.clone()), (b.clone(), c.clone())];
        let done = execute_batch_rename(&pairs).expect("batch rename");
        assert_eq!(done.len(), 2);
        assert!(!a.exists());
        assert_eq!(fs::read(&b).expect("read b"), b"A");
        assert_eq!(fs::read(&c).expect("read c"), b"B");

        let outcome = execute_undo_for_test(UndoAction::RenameBatch { pairs: done });
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert_eq!(fs::read(&a).expect("read a"), b"A");
        assert_eq!(fs::read(&b).expect("read b"), b"B");
        assert!(!c.exists());

        fs::remove_dir_all(dir).ok();
    }
}
