//! Historial de deshacer. Las operaciones de restauración se ejecutan siempre
//! en un hilo de trabajo; la UI solo recibe el resultado por canal.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::fs_ops::FsMessage;
use crate::util::same_path;

/// Acción reversible registrada al completar una operación.
#[derive(Clone, Debug)]
pub enum UndoAction {
    Trash {
        paths: Vec<PathBuf>,
        /// Segundos UNIX aproximados en los que se envió a la papelera.
        deleted_at: i64,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    BatchRename {
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    Move {
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    Copy {
        created: Vec<PathBuf>,
    },
    Create {
        created: Vec<PathBuf>,
    },
}

#[derive(Debug)]
pub struct UndoOutcome {
    pub summary: String,
    pub error: Option<String>,
    pub refresh_dirs: Vec<PathBuf>,
}

/// Ejecuta una acción de deshacer en segundo plano.
pub fn spawn_undo(ctx: eframe::egui::Context, tx: Sender<FsMessage>, action: UndoAction) {
    thread::spawn(move || {
        let outcome = execute(action);
        let _ = tx.send(FsMessage::UndoFinished { outcome });
        ctx.request_repaint();
    });
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) fn execute_for_test(action: UndoAction) -> UndoOutcome {
    execute(action)
}

fn execute(action: UndoAction) -> UndoOutcome {
    match action {
        UndoAction::Trash { paths, deleted_at } => restore_trash(paths, deleted_at),
        UndoAction::Rename { from, to } => undo_rename(from, to),
        UndoAction::BatchRename { pairs } => undo_batch_rename(pairs),
        UndoAction::Move { pairs } => undo_move(pairs),
        UndoAction::Copy { created } => trash_created(created, "copias"),
        UndoAction::Create { created } => trash_created(created, "creaciones"),
    }
}

fn undo_batch_rename(pairs: Vec<(PathBuf, PathBuf)>) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    let mut reversed = Vec::with_capacity(pairs.len());
    for (from, to) in pairs.into_iter().rev() {
        for p in [&from, &to] {
            if let Some(parent) = p.parent() {
                push_refresh(&mut refresh_dirs, parent.to_path_buf());
            }
        }
        reversed.push((to, from));
    }

    match crate::bulk_rename::execute_batch_rename(&reversed) {
        Ok(done) => UndoOutcome {
            summary: count_summary("renombrados de vuelta", done.len()),
            error: None,
            refresh_dirs,
        },
        Err(err) => failure(err, refresh_dirs),
    }
}

fn restore_trash(originals: Vec<PathBuf>, deleted_at: i64) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for path in &originals {
        if let Some(parent) = path.parent() {
            push_refresh(&mut refresh_dirs, parent.to_path_buf());
        }
    }

    let mut items = match trash::os_limited::list() {
        Ok(items) => items,
        Err(err) => {
            return failure(format!("No se pudo leer la papelera: {err}"), refresh_dirs);
        }
    };

    let mut selected = Vec::new();
    let mut missing = Vec::new();
    for original in originals {
        let candidate = items
            .iter()
            .enumerate()
            .filter(|(_, item)| same_path(&item.original_path(), &original))
            .min_by_key(|(_, item)| {
                (
                    (item.time_deleted.saturating_sub(deleted_at)).unsigned_abs(),
                    std::cmp::Reverse(item.time_deleted),
                )
            })
            .map(|(index, _)| index);

        match candidate {
            Some(index) => selected.push(items.remove(index)),
            None => missing.push(original),
        }
    }

    if selected.is_empty() {
        return failure(
            format!(
                "No se encontraron en la papelera {} elemento(s).",
                missing.len()
            ),
            refresh_dirs,
        );
    }

    let restored = selected.len();
    match trash::os_limited::restore_all(selected) {
        Ok(()) => UndoOutcome {
            summary: count_summary("restaurados", restored),
            error: None,
            refresh_dirs,
        },
        Err(err) => failure(
            format!("No se pudo restaurar desde la papelera: {err}"),
            refresh_dirs,
        ),
    }
}

fn undo_rename(from: PathBuf, to: PathBuf) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for path in [&from, &to] {
        if let Some(parent) = path.parent() {
            push_refresh(&mut refresh_dirs, parent.to_path_buf());
        }
    }

    if !to.exists() {
        return failure(format!("«{}» ya no existe.", to.display()), refresh_dirs);
    }
    if from.exists() && !same_path(&from, &to) {
        return failure(
            format!("No se puede restaurar «{}»: ya existe.", from.display()),
            refresh_dirs,
        );
    }

    match fs::rename(&to, &from) {
        Ok(()) => UndoOutcome {
            summary: "Deshecho: nombre original restaurado.".to_owned(),
            error: None,
            refresh_dirs,
        },
        Err(err) => failure(
            format!(
                "No se pudo restaurar el nombre de «{}»: {err}",
                to.display()
            ),
            refresh_dirs,
        ),
    }
}

fn undo_move(pairs: Vec<(PathBuf, PathBuf)>) -> UndoOutcome {
    match crate::fs_ops::undo_move_pairs(pairs) {
        Ok((moved, errors, refresh_dirs)) => {
            if moved == 0 {
                return failure(
                    errors
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "No se pudo deshacer el movimiento.".to_owned()),
                    refresh_dirs,
                );
            }

            let mut summary = count_summary("movidos de vuelta", moved);
            if !errors.is_empty() {
                summary.push_str(&format!(" · {} con error", errors.len()));
            }
            UndoOutcome {
                summary,
                error: None,
                refresh_dirs,
            }
        }
        Err(err) => failure(err, Vec::new()),
    }
}

fn trash_created(created: Vec<PathBuf>, noun: &str) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for path in &created {
        if let Some(parent) = path.parent() {
            push_refresh(&mut refresh_dirs, parent.to_path_buf());
        }
    }

    let existing: Vec<PathBuf> = created.into_iter().filter(|path| path.exists()).collect();
    if existing.is_empty() {
        return failure(
            format!("Las {noun} ya no existen o no se pueden deshacer."),
            refresh_dirs,
        );
    }

    let count = existing.len();
    match trash::delete_all(&existing) {
        Ok(()) => UndoOutcome {
            summary: count_summary("enviados a la papelera", count),
            error: None,
            refresh_dirs,
        },
        Err(err) => failure(format!("No se pudo deshacer: {err}"), refresh_dirs),
    }
}

fn failure(message: String, refresh_dirs: Vec<PathBuf>) -> UndoOutcome {
    UndoOutcome {
        summary: String::new(),
        error: Some(message),
        refresh_dirs,
    }
}

fn count_summary(action: &str, count: usize) -> String {
    if count == 1 {
        format!("Deshecho: {action} 1 elemento")
    } else {
        format!("Deshecho: {action} {count} elementos")
    }
}

fn push_refresh(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing| same_path(existing, &path)) {
        paths.push(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_undo_restores_original_name() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("yex-undo-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).expect("carpeta temporal");
        let original = dir.join("original.txt");
        let renamed = dir.join("renombrado.txt");
        fs::write(&renamed, b"datos").expect("archivo renombrado");

        let outcome = execute(UndoAction::Rename {
            from: original.clone(),
            to: renamed.clone(),
        });

        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(original.exists());
        assert!(!renamed.exists());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn trash_undo_restores_deleted_file() {
        // El runner headless de Windows Server no conserva los archivos de
        // tempfile en la Papelera de reciclaje.
        if std::env::var_os("CI").is_some() {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("yex-undo-trash-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).expect("carpeta temporal");
        let file = dir.join("borrar.txt");
        fs::write(&file, b"datos").expect("archivo temporal");
        trash::delete_all([&file]).expect("enviar a la papelera");
        assert!(!file.exists());

        let outcome = execute(UndoAction::Trash {
            paths: vec![file.clone()],
            deleted_at: unix_now(),
        });

        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(file.exists());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn create_undo_sends_new_file_to_trash() {
        // El runner headless de Windows Server no conserva los archivos de
        // tempfile en la Papelera de reciclaje.
        if std::env::var_os("CI").is_some() {
            return;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("yex-undo-create-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).expect("carpeta temporal");
        let file = dir.join("nuevo.txt");
        fs::write(&file, b"datos").expect("archivo temporal");

        let outcome = execute(UndoAction::Create {
            created: vec![file.clone()],
        });
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(!file.exists());

        // Limpieza: recuperar el archivo de la papelera.
        let restore = execute(UndoAction::Trash {
            paths: vec![file.clone()],
            deleted_at: unix_now(),
        });
        assert!(restore.error.is_none(), "{:?}", restore.error);
        assert!(file.exists());
        fs::remove_dir_all(dir).ok();
    }
}
