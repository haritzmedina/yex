//! Historial de deshacer/rehacer. Las operaciones se ejecutan siempre en un
//! hilo de trabajo; la UI solo recibe el resultado por canal.

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::fs_ops::{self, FsMessage};
use crate::util::{same_path, to_fs_path};

pub const HISTORY_LIMIT: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoDirection {
    Undo,
    Redo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoActionKind {
    Move,
    Copy,
    Rename,
    Create,
    Trash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateEntry {
    pub path: PathBuf,
    pub is_dir: bool,
}

/// Acción reversible registrada al completar una operación.
#[allow(clippy::enum_variant_names)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoAction {
    /// `(original_src, actual_dst)`.
    MoveBatch { pairs: Vec<(PathBuf, PathBuf)> },
    /// `(optional_original_src, actual_created_dst)`.
    CopyBatch {
        entries: Vec<(Option<PathBuf>, PathBuf)>,
    },
    /// `(old_path, new_path)`; unifica renombrado simple y masivo.
    RenameBatch { pairs: Vec<(PathBuf, PathBuf)> },
    CreateBatch { entries: Vec<CreateEntry> },
    TrashBatch { paths: Vec<PathBuf>, deleted_at: i64 },
}

impl UndoAction {
    pub fn kind(&self) -> UndoActionKind {
        match self {
            Self::MoveBatch { .. } => UndoActionKind::Move,
            Self::CopyBatch { .. } => UndoActionKind::Copy,
            Self::RenameBatch { .. } => UndoActionKind::Rename,
            Self::CreateBatch { .. } => UndoActionKind::Create,
            Self::TrashBatch { .. } => UndoActionKind::Trash,
        }
    }

    pub fn item_count(&self) -> usize {
        match self {
            Self::MoveBatch { pairs } => pairs.len(),
            Self::CopyBatch { entries } => entries.len(),
            Self::RenameBatch { pairs } => pairs.len(),
            Self::CreateBatch { entries } => entries.len(),
            Self::TrashBatch { paths, .. } => paths.len(),
        }
    }

    pub fn can_redo(&self) -> bool {
        match self {
            Self::CopyBatch { entries } => entries.iter().any(|(source, _)| source.is_some()),
            _ => true,
        }
    }
}

#[derive(Debug, Default)]
pub struct UndoHistory {
    undo_stack: VecDeque<UndoAction>,
    redo_stack: VecDeque<UndoAction>,
}

impl UndoHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, action: UndoAction) {
        push_bounded(&mut self.undo_stack, action);
        self.redo_stack.clear();
    }

    pub fn peek_undo(&self) -> Option<&UndoAction> {
        self.undo_stack.back()
    }

    pub fn peek_redo(&self) -> Option<&UndoAction> {
        self.redo_stack.back()
    }

    pub fn pop_undo(&mut self) -> Option<UndoAction> {
        self.undo_stack.pop_back()
    }

    pub fn pop_redo(&mut self) -> Option<UndoAction> {
        self.redo_stack.pop_back()
    }

    pub fn push_undo_restored(&mut self, action: UndoAction) {
        push_bounded(&mut self.undo_stack, action);
    }

    pub fn push_redo(&mut self, action: UndoAction) {
        push_bounded(&mut self.redo_stack, action);
    }

    #[allow(dead_code)]
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    #[allow(dead_code)]
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }
}

fn push_bounded(stack: &mut VecDeque<UndoAction>, action: UndoAction) {
    if stack.len() >= HISTORY_LIMIT {
        stack.pop_front();
    }
    stack.push_back(action);
}

#[derive(Clone, Debug)]
pub struct UndoOutcome {
    pub direction: UndoDirection,
    pub kind: UndoActionKind,
    pub affected_count: usize,
    /// Acción original ejecutada.
    pub action: UndoAction,
    /// Acción para la pila opuesta si el resultado tuvo éxito.
    pub next_action: Option<UndoAction>,
    /// Rutas resultantes en disco para seleccionar en la interfaz.
    pub focus_paths: Vec<PathBuf>,
    pub refresh_dirs: Vec<PathBuf>,
    pub touches_trash: bool,
    pub error: Option<String>,
    pub partial_errors: Vec<String>,
    /// Texto descriptivo temporal hasta la internacionalización de la UI.
    pub summary: String,
}

/// Ejecuta una acción de deshacer en segundo plano.
pub fn spawn_undo(ctx: eframe::egui::Context, tx: Sender<FsMessage>, action: UndoAction) {
    thread::spawn(move || {
        let outcome = execute_direction(action, UndoDirection::Undo);
        let _ = tx.send(FsMessage::UndoFinished { outcome });
        ctx.request_repaint();
    });
}

/// Ejecuta una acción de rehacer en segundo plano.
pub fn spawn_redo(ctx: eframe::egui::Context, tx: Sender<FsMessage>, action: UndoAction) {
    thread::spawn(move || {
        let outcome = execute_direction(action, UndoDirection::Redo);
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
pub(crate) fn execute_undo_for_test(action: UndoAction) -> UndoOutcome {
    execute_direction(action, UndoDirection::Undo)
}

#[cfg(test)]
pub(crate) fn execute_redo_for_test(action: UndoAction) -> UndoOutcome {
    execute_direction(action, UndoDirection::Redo)
}

fn execute_direction(action: UndoAction, direction: UndoDirection) -> UndoOutcome {
    match (direction, action.clone()) {
        (UndoDirection::Undo, UndoAction::MoveBatch { pairs }) => undo_move_batch(action, &pairs),
        (UndoDirection::Redo, UndoAction::MoveBatch { pairs }) => redo_move_batch(action, &pairs),
        (UndoDirection::Undo, UndoAction::CopyBatch { entries }) => {
            undo_copy_batch(action, &entries)
        }
        (UndoDirection::Redo, UndoAction::CopyBatch { entries }) => {
            redo_copy_batch(action, &entries)
        }
        (UndoDirection::Undo, UndoAction::RenameBatch { pairs }) => {
            undo_rename_batch(action, &pairs)
        }
        (UndoDirection::Redo, UndoAction::RenameBatch { pairs }) => {
            redo_rename_batch(action, &pairs)
        }
        (UndoDirection::Undo, UndoAction::CreateBatch { entries }) => {
            undo_create_batch(action, &entries)
        }
        (UndoDirection::Redo, UndoAction::CreateBatch { entries }) => {
            redo_create_batch(action, &entries)
        }
        (UndoDirection::Undo, UndoAction::TrashBatch { paths, deleted_at }) => {
            undo_trash_batch(action, &paths, deleted_at)
        }
        (UndoDirection::Redo, UndoAction::TrashBatch { paths, .. }) => {
            redo_trash_batch(action, &paths)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_outcome(
    direction: UndoDirection,
    action: UndoAction,
    affected_count: usize,
    next_action: Option<UndoAction>,
    focus_paths: Vec<PathBuf>,
    refresh_dirs: Vec<PathBuf>,
    touches_trash: bool,
    partial_errors: Vec<String>,
) -> UndoOutcome {
    let kind = action.kind();
    let verb = match direction {
        UndoDirection::Undo => "Deshecho",
        UndoDirection::Redo => "Rehecho",
    };
    let label = match kind {
        UndoActionKind::Move => "movimiento",
        UndoActionKind::Copy => "copia",
        UndoActionKind::Rename => "renombrado",
        UndoActionKind::Create => "creación",
        UndoActionKind::Trash => "papelera",
    };
    let mut summary = if affected_count > 0 {
        format!("{verb}: {label} ({affected_count} elemento(s))")
    } else {
        String::new()
    };
    if affected_count > 0 && !partial_errors.is_empty() {
        summary.push_str(&format!(" · {} con error", partial_errors.len()));
    }

    let error = if affected_count == 0 {
        if partial_errors.is_empty() {
            Some(format!(
                "No se pudo {} la operación.",
                if direction == UndoDirection::Undo {
                    "deshacer"
                } else {
                    "rehacer"
                }
            ))
        } else if partial_errors.len() == 1 {
            Some(partial_errors[0].clone())
        } else {
            Some(partial_errors.join(" · "))
        }
    } else {
        None
    };

    UndoOutcome {
        direction,
        kind,
        affected_count,
        action,
        next_action,
        focus_paths,
        refresh_dirs,
        touches_trash,
        error,
        partial_errors,
        summary,
    }
}

fn push_refresh(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing| same_path(existing, &path)) {
        paths.push(path);
    }
}

fn push_parent_refresh(refresh_dirs: &mut Vec<PathBuf>, path: &std::path::Path) {
    if let Some(parent) = path.parent() {
        push_refresh(refresh_dirs, parent.to_path_buf());
    }
}

fn undo_move_batch(action: UndoAction, pairs: &[(PathBuf, PathBuf)]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for (original, actual) in pairs {
        push_parent_refresh(&mut refresh_dirs, original);
        push_parent_refresh(&mut refresh_dirs, actual);
    }

    let mut succeeded = vec![false; pairs.len()];
    let mut partial_errors = Vec::new();
    for index in (0..pairs.len()).rev() {
        let (original_src, actual_dst) = &pairs[index];
        if fs::symlink_metadata(to_fs_path(actual_dst)).is_err() {
            partial_errors.push(format!("«{}» ya no existe.", actual_dst.display()));
            continue;
        }
        if !same_path(actual_dst, original_src)
            && fs::symlink_metadata(to_fs_path(original_src)).is_ok()
        {
            partial_errors.push(format!(
                "No se puede restaurar «{}»: «{}» ya existe.",
                original_src.display(),
                actual_dst.display()
            ));
            continue;
        }
        match fs_ops::move_path_no_overwrite(actual_dst, original_src) {
            Ok(()) => succeeded[index] = true,
            Err(error) => partial_errors.push(error),
        }
    }

    let succeeded_pairs: Vec<(PathBuf, PathBuf)> = pairs
        .iter()
        .zip(succeeded.iter())
        .filter_map(|(pair, ok)| if *ok { Some(pair.clone()) } else { None })
        .collect();
    let focus_paths = succeeded_pairs
        .iter()
        .map(|(original, _)| original.clone())
        .collect();
    let affected_count = succeeded_pairs.len();
    let next_action = if succeeded_pairs.is_empty() {
        None
    } else {
        Some(UndoAction::MoveBatch {
            pairs: succeeded_pairs,
        })
    };
    finish_outcome(
        UndoDirection::Undo,
        action,
        affected_count,
        next_action,
        focus_paths,
        refresh_dirs,
        false,
        partial_errors,
    )
}

fn redo_move_batch(action: UndoAction, pairs: &[(PathBuf, PathBuf)]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for (original, actual) in pairs {
        push_parent_refresh(&mut refresh_dirs, original);
        push_parent_refresh(&mut refresh_dirs, actual);
    }

    let mut succeeded = vec![false; pairs.len()];
    let mut partial_errors = Vec::new();
    for (index, (original_src, actual_dst)) in pairs.iter().enumerate() {
        if fs::symlink_metadata(to_fs_path(original_src)).is_err() {
            partial_errors.push(format!("«{}» ya no existe.", original_src.display()));
            continue;
        }
        if !same_path(original_src, actual_dst)
            && fs::symlink_metadata(to_fs_path(actual_dst)).is_ok()
        {
            partial_errors.push(format!(
                "No se puede mover «{}» a «{}»: el destino ya existe.",
                original_src.display(),
                actual_dst.display()
            ));
            continue;
        }
        match fs_ops::move_path_no_overwrite(original_src, actual_dst) {
            Ok(()) => succeeded[index] = true,
            Err(error) => partial_errors.push(error),
        }
    }

    let succeeded_pairs: Vec<(PathBuf, PathBuf)> = pairs
        .iter()
        .zip(succeeded.iter())
        .filter_map(|(pair, ok)| if *ok { Some(pair.clone()) } else { None })
        .collect();
    let focus_paths = succeeded_pairs
        .iter()
        .map(|(_, actual)| actual.clone())
        .collect();
    let affected_count = succeeded_pairs.len();
    let next_action = if succeeded_pairs.is_empty() {
        None
    } else {
        Some(UndoAction::MoveBatch {
            pairs: succeeded_pairs,
        })
    };
    finish_outcome(
        UndoDirection::Redo,
        action,
        affected_count,
        next_action,
        focus_paths,
        refresh_dirs,
        false,
        partial_errors,
    )
}

fn undo_copy_batch(action: UndoAction, entries: &[(Option<PathBuf>, PathBuf)]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for (_, destination) in entries {
        push_parent_refresh(&mut refresh_dirs, destination);
    }

    let mut affected_count = 0usize;
    let mut next_entries = Vec::new();
    let mut partial_errors = Vec::new();
    let mut touches_trash = false;

    for (optional_source, destination) in entries {
        if fs::symlink_metadata(to_fs_path(destination)).is_err() {
            partial_errors.push(format!("«{}» ya no existe.", destination.display()));
            continue;
        }

        let remove_without_trash = optional_source
            .as_ref()
            .is_some_and(|source| fs::symlink_metadata(to_fs_path(source)).is_ok());
        let result = if remove_without_trash {
            fs_ops::remove_any_path(destination).map_err(|error| {
                format!(
                    "No se pudo eliminar la copia «{}»: {error}",
                    destination.display()
                )
            })
        } else {
            touches_trash = true;
            trash::delete(destination).map_err(|error| {
                format!(
                    "No se pudo enviar la copia «{}» a la papelera: {error}",
                    destination.display()
                )
            })
        };

        match result {
            Ok(()) => {
                affected_count += 1;
                if optional_source.is_some() {
                    next_entries.push((optional_source.clone(), destination.clone()));
                }
            }
            Err(error) => partial_errors.push(error),
        }
    }

    let next_action = if next_entries.is_empty() {
        None
    } else {
        Some(UndoAction::CopyBatch {
            entries: next_entries,
        })
    };
    finish_outcome(
        UndoDirection::Undo,
        action,
        affected_count,
        next_action,
        Vec::new(),
        refresh_dirs,
        touches_trash,
        partial_errors,
    )
}

fn redo_copy_batch(action: UndoAction, entries: &[(Option<PathBuf>, PathBuf)]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for (optional_source, destination) in entries {
        if let Some(source) = optional_source {
            push_parent_refresh(&mut refresh_dirs, source);
        }
        push_parent_refresh(&mut refresh_dirs, destination);
    }

    let mut next_entries = Vec::new();
    let mut focus_paths = Vec::new();
    let mut partial_errors = Vec::new();

    for (optional_source, destination) in entries {
        let Some(source) = optional_source else {
            continue;
        };
        if fs::symlink_metadata(to_fs_path(source)).is_err() {
            partial_errors.push(format!("«{}» ya no existe.", source.display()));
            continue;
        }
        if fs::symlink_metadata(to_fs_path(destination)).is_ok() {
            partial_errors.push(format!(
                "No se puede copiar «{}»: «{}» ya existe.",
                source.display(),
                destination.display()
            ));
            continue;
        }
        match fs_ops::copy_path_no_overwrite(source, destination) {
            Ok(()) => {
                focus_paths.push(destination.clone());
                next_entries.push((Some(source.clone()), destination.clone()));
            }
            Err(error) => partial_errors.push(error),
        }
    }

    let affected_count = focus_paths.len();
    let next_action = if next_entries.is_empty() {
        None
    } else {
        Some(UndoAction::CopyBatch {
            entries: next_entries,
        })
    };
    finish_outcome(
        UndoDirection::Redo,
        action,
        affected_count,
        next_action,
        focus_paths,
        refresh_dirs,
        false,
        partial_errors,
    )
}

fn undo_rename_batch(action: UndoAction, pairs: &[(PathBuf, PathBuf)]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for (from, to) in pairs {
        push_parent_refresh(&mut refresh_dirs, from);
        push_parent_refresh(&mut refresh_dirs, to);
    }

    if pairs.is_empty() {
        return finish_outcome(
            UndoDirection::Undo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            false,
            Vec::new(),
        );
    }

    if pairs.len() == 1 {
        let (from, to) = &pairs[0];
        let mut partial_errors = Vec::new();
        if fs::symlink_metadata(to_fs_path(to)).is_err() {
            partial_errors.push(format!("«{}» ya no existe.", to.display()));
        } else if fs::symlink_metadata(to_fs_path(from)).is_ok() && !same_path(from, to) {
            partial_errors.push(format!(
                "No se puede restaurar «{}»: ya existe.",
                from.display()
            ));
        } else {
            match fs::rename(to_fs_path(to), to_fs_path(from)) {
                Ok(()) => {
                    let next = Some(UndoAction::RenameBatch {
                        pairs: pairs.to_vec(),
                    });
                    return finish_outcome(
                        UndoDirection::Undo,
                        action,
                        1,
                        next,
                        vec![from.clone()],
                        refresh_dirs,
                        false,
                        Vec::new(),
                    );
                }
                Err(error) => partial_errors.push(format!(
                    "No se pudo restaurar el nombre de «{}»: {error}",
                    to.display()
                )),
            }
        }
        return finish_outcome(
            UndoDirection::Undo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            false,
            partial_errors,
        );
    }

    let mut reversed = Vec::with_capacity(pairs.len());
    for (from, to) in pairs.iter().rev() {
        reversed.push((to.clone(), from.clone()));
    }
    match crate::bulk_rename::execute_batch_rename(&reversed) {
        Ok(done) => {
            let mut forward: Vec<(PathBuf, PathBuf)> = done
                .into_iter()
                .map(|(new_path, old_path)| (old_path, new_path))
                .collect();
            forward.reverse();
            let affected_count = forward.len();
            let focus_paths = forward.iter().map(|(from, _)| from.clone()).collect();
            let next = if forward.is_empty() {
                None
            } else {
                Some(UndoAction::RenameBatch { pairs: forward })
            };
            finish_outcome(
                UndoDirection::Undo,
                action,
                affected_count,
                next,
                focus_paths,
                refresh_dirs,
                false,
                Vec::new(),
            )
        }
        Err(error) => finish_outcome(
            UndoDirection::Undo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            false,
            vec![error],
        ),
    }
}

fn redo_rename_batch(action: UndoAction, pairs: &[(PathBuf, PathBuf)]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for (from, to) in pairs {
        push_parent_refresh(&mut refresh_dirs, from);
        push_parent_refresh(&mut refresh_dirs, to);
    }

    if pairs.is_empty() {
        return finish_outcome(
            UndoDirection::Redo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            false,
            Vec::new(),
        );
    }

    if pairs.len() == 1 {
        let (from, to) = &pairs[0];
        let mut partial_errors = Vec::new();
        if fs::symlink_metadata(to_fs_path(from)).is_err() {
            partial_errors.push(format!("«{}» ya no existe.", from.display()));
        } else if fs::symlink_metadata(to_fs_path(to)).is_ok() && !same_path(from, to) {
            partial_errors.push(format!(
                "No se puede renombrar «{}»: «{}» ya existe.",
                from.display(),
                to.display()
            ));
        } else {
            match fs::rename(to_fs_path(from), to_fs_path(to)) {
                Ok(()) => {
                    let next = Some(UndoAction::RenameBatch {
                        pairs: pairs.to_vec(),
                    });
                    return finish_outcome(
                        UndoDirection::Redo,
                        action,
                        1,
                        next,
                        vec![to.clone()],
                        refresh_dirs,
                        false,
                        Vec::new(),
                    );
                }
                Err(error) => partial_errors.push(format!(
                    "No se pudo renombrar «{}»: {error}",
                    from.display()
                )),
            }
        }
        return finish_outcome(
            UndoDirection::Redo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            false,
            partial_errors,
        );
    }

    match crate::bulk_rename::execute_batch_rename(pairs) {
        Ok(done) => {
            let affected_count = done.len();
            let focus_paths = done.iter().map(|(_, to)| to.clone()).collect();
            let next = if done.is_empty() {
                None
            } else {
                Some(UndoAction::RenameBatch { pairs: done })
            };
            finish_outcome(
                UndoDirection::Redo,
                action,
                affected_count,
                next,
                focus_paths,
                refresh_dirs,
                false,
                Vec::new(),
            )
        }
        Err(error) => finish_outcome(
            UndoDirection::Redo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            false,
            vec![error],
        ),
    }
}

fn undo_create_batch(action: UndoAction, entries: &[CreateEntry]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for entry in entries {
        push_parent_refresh(&mut refresh_dirs, &entry.path);
    }

    let mut affected_count = 0usize;
    let mut next_entries = Vec::new();
    let mut partial_errors = Vec::new();

    for entry in entries {
        let path = &entry.path;
        let fs_path = to_fs_path(path);
        if fs::symlink_metadata(&fs_path).is_err() {
            partial_errors.push(format!("«{}» ya no existe.", path.display()));
            continue;
        }

        if entry.is_dir {
            match fs::read_dir(&fs_path) {
                Ok(mut children) => {
                    if children.next().is_some() {
                        partial_errors.push(format!(
                            "No se eliminó la carpeta «{}» porque contiene elementos; se conserva para evitar pérdida de datos.",
                            path.display()
                        ));
                        continue;
                    }
                }
                Err(error) => {
                    partial_errors.push(format!(
                        "No se pudo leer la carpeta «{}»: {error}",
                        path.display()
                    ));
                    continue;
                }
            }
            match fs::remove_dir(&fs_path) {
                Ok(()) => {
                    affected_count += 1;
                    next_entries.push(entry.clone());
                }
                Err(error) => partial_errors.push(format!(
                    "No se pudo eliminar la carpeta «{}»: {error}",
                    path.display()
                )),
            }
        } else {
            match fs::symlink_metadata(&fs_path) {
                Ok(metadata) if metadata.len() > 0 => {
                    partial_errors.push(format!(
                        "No se eliminó el archivo «{}» porque fue modificado y contiene datos; se conserva para evitar pérdida de datos.",
                        path.display()
                    ));
                    continue;
                }
                Ok(_) => {}
                Err(error) => {
                    partial_errors.push(format!(
                        "No se pudo leer el archivo «{}»: {error}",
                        path.display()
                    ));
                    continue;
                }
            }
            match fs::remove_file(&fs_path) {
                Ok(()) => {
                    affected_count += 1;
                    next_entries.push(entry.clone());
                }
                Err(error) => partial_errors.push(format!(
                    "No se pudo eliminar el archivo «{}»: {error}",
                    path.display()
                )),
            }
        }
    }

    let next_action = if next_entries.is_empty() {
        None
    } else {
        Some(UndoAction::CreateBatch {
            entries: next_entries,
        })
    };
    finish_outcome(
        UndoDirection::Undo,
        action,
        affected_count,
        next_action,
        Vec::new(),
        refresh_dirs,
        false,
        partial_errors,
    )
}

fn redo_create_batch(action: UndoAction, entries: &[CreateEntry]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for entry in entries {
        push_parent_refresh(&mut refresh_dirs, &entry.path);
    }

    let mut next_entries = Vec::new();
    let mut focus_paths = Vec::new();
    let mut partial_errors = Vec::new();

    for entry in entries {
        let path = &entry.path;
        let fs_path = to_fs_path(path);
        if fs::symlink_metadata(&fs_path).is_ok() {
            partial_errors.push(format!("No se puede crear «{}»: ya existe.", path.display()));
            continue;
        }

        let result = if entry.is_dir {
            fs::create_dir(&fs_path).map_err(|error| {
                format!("No se pudo crear la carpeta «{}»: {error}", path.display())
            })
        } else {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&fs_path)
                .map(|_| ())
                .map_err(|error| {
                    format!("No se pudo crear el archivo «{}»: {error}", path.display())
                })
        };

        match result {
            Ok(()) => {
                focus_paths.push(path.clone());
                next_entries.push(entry.clone());
            }
            Err(error) => partial_errors.push(error),
        }
    }

    let affected_count = focus_paths.len();
    let next_action = if next_entries.is_empty() {
        None
    } else {
        Some(UndoAction::CreateBatch {
            entries: next_entries,
        })
    };
    finish_outcome(
        UndoDirection::Redo,
        action,
        affected_count,
        next_action,
        focus_paths,
        refresh_dirs,
        false,
        partial_errors,
    )
}

fn undo_trash_batch(action: UndoAction, originals: &[PathBuf], deleted_at: i64) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for path in originals {
        push_parent_refresh(&mut refresh_dirs, path);
    }

    let mut items = match trash::os_limited::list() {
        Ok(items) => items,
        Err(error) => {
            return finish_outcome(
                UndoDirection::Undo,
                action,
                0,
                None,
                Vec::new(),
                refresh_dirs,
                true,
                vec![format!("No se pudo leer la papelera: {error}")],
            );
        }
    };

    let mut selected = Vec::new();
    let mut selected_originals = Vec::new();
    let mut partial_errors = Vec::new();
    for original in originals {
        let candidate = items
            .iter()
            .enumerate()
            .filter(|(_, item)| same_path(&item.original_path(), original))
            .min_by_key(|(_, item)| {
                (
                    (item.time_deleted.saturating_sub(deleted_at)).unsigned_abs(),
                    std::cmp::Reverse(item.time_deleted),
                )
            })
            .map(|(index, _)| index);

        match candidate {
            Some(index) => {
                selected.push(items.remove(index));
                selected_originals.push(original.clone());
            }
            None => partial_errors.push(format!(
                "No se encontró en la papelera «{}».",
                original.display()
            )),
        }
    }

    if selected.is_empty() {
        return finish_outcome(
            UndoDirection::Undo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            true,
            partial_errors,
        );
    }

    let restored_paths = selected_originals;
    let affected_count = restored_paths.len();
    match trash::os_limited::restore_all(selected) {
        Ok(()) => {
            let next = Some(UndoAction::TrashBatch {
                paths: restored_paths.clone(),
                deleted_at: unix_now(),
            });
            finish_outcome(
                UndoDirection::Undo,
                action,
                affected_count,
                next,
                restored_paths,
                refresh_dirs,
                true,
                partial_errors,
            )
        }
        Err(error) => {
            partial_errors.push(format!("No se pudo restaurar desde la papelera: {error}"));
            finish_outcome(
                UndoDirection::Undo,
                action,
                0,
                None,
                Vec::new(),
                refresh_dirs,
                true,
                partial_errors,
            )
        }
    }
}

fn redo_trash_batch(action: UndoAction, paths: &[PathBuf]) -> UndoOutcome {
    let mut refresh_dirs = Vec::new();
    for path in paths {
        push_parent_refresh(&mut refresh_dirs, path);
    }

    let mut existing = Vec::new();
    let mut partial_errors = Vec::new();
    for path in paths {
        if fs::symlink_metadata(to_fs_path(path)).is_ok() {
            existing.push(path.clone());
        } else {
            partial_errors.push(format!("«{}» ya no existe.", path.display()));
        }
    }

    if existing.is_empty() {
        return finish_outcome(
            UndoDirection::Redo,
            action,
            0,
            None,
            Vec::new(),
            refresh_dirs,
            true,
            partial_errors,
        );
    }

    let count = existing.len();
    match trash::delete_all(&existing) {
        Ok(()) => {
            let next = Some(UndoAction::TrashBatch {
                paths: existing,
                deleted_at: unix_now(),
            });
            finish_outcome(
                UndoDirection::Redo,
                action,
                count,
                next,
                Vec::new(),
                refresh_dirs,
                true,
                partial_errors,
            )
        }
        Err(error) => {
            partial_errors.push(format!("No se pudo enviar a la papelera: {error}"));
            finish_outcome(
                UndoDirection::Redo,
                action,
                0,
                None,
                Vec::new(),
                refresh_dirs,
                true,
                partial_errors,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("yex-undo-{label}-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).expect("carpeta temporal");
        dir
    }

    #[test]
    fn rename_undo_restores_original_name() {
        let dir = temp_dir("rename");
        let original = dir.join("original.txt");
        let renamed = dir.join("renombrado.txt");
        fs::write(&renamed, b"datos").expect("archivo renombrado");

        let outcome = execute_undo_for_test(UndoAction::RenameBatch {
            pairs: vec![(original.clone(), renamed.clone())],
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
        let dir = temp_dir("trash");
        let file = dir.join("borrar.txt");
        fs::write(&file, b"datos").expect("archivo temporal");
        trash::delete_all([&file]).expect("enviar a la papelera");
        assert!(!file.exists());

        let outcome = execute_undo_for_test(UndoAction::TrashBatch {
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
        let dir = temp_dir("create-trash");
        let file = dir.join("nuevo.txt");
        fs::write(&file, b"datos").expect("archivo temporal");

        let outcome = execute_undo_for_test(UndoAction::CopyBatch {
            entries: vec![(None, file.clone())],
        });
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(outcome.touches_trash);
        assert!(!file.exists());
        assert!(outcome.next_action.is_none());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn create_undo_removes_empty_file_and_protects_modified_file() {
        let dir = temp_dir("create");
        let empty = dir.join("nuevo.txt");
        let modified = dir.join("modificado.txt");
        let folder = dir.join("vacia");
        fs::write(&empty, b"").expect("archivo temporal");
        fs::write(&modified, b"datos").expect("archivo modificado");
        fs::create_dir(&folder).expect("carpeta vacia");

        let outcome = execute_undo_for_test(UndoAction::CreateBatch {
            entries: vec![
                CreateEntry {
                    path: empty.clone(),
                    is_dir: false,
                },
                CreateEntry {
                    path: folder.clone(),
                    is_dir: true,
                },
                CreateEntry {
                    path: modified.clone(),
                    is_dir: false,
                },
            ],
        });

        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert_eq!(outcome.affected_count, 2);
        assert_eq!(outcome.partial_errors.len(), 1);
        assert!(!empty.exists());
        assert!(!folder.exists());
        assert!(modified.exists());
        assert_eq!(fs::read(&modified).expect("leer modificado"), b"datos");

        let redo = execute_redo_for_test(UndoAction::CreateBatch {
            entries: vec![
                CreateEntry {
                    path: empty.clone(),
                    is_dir: false,
                },
                CreateEntry {
                    path: folder.clone(),
                    is_dir: true,
                },
            ],
        });
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert!(empty.exists());
        assert!(folder.is_dir());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rename_case_only_undo_and_redo() {
        let dir = temp_dir("rename-case");
        let original = dir.join("prueba.txt");
        let renamed = dir.join("PRUEBA.txt");
        fs::write(&original, b"contenido").expect("archivo");

        let forward = execute_redo_for_test(UndoAction::RenameBatch {
            pairs: vec![(original.clone(), renamed.clone())],
        });
        assert!(forward.error.is_none(), "{:?}", forward.error);
        assert!(renamed.exists());

        let undo = execute_undo_for_test(UndoAction::RenameBatch {
            pairs: vec![(original.clone(), renamed.clone())],
        });
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert!(original.exists());
        assert_eq!(fs::read(&original).expect("leer original"), b"contenido");

        let redo = execute_redo_for_test(UndoAction::RenameBatch {
            pairs: vec![(original.clone(), renamed.clone())],
        });
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert!(renamed.exists());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn chained_batch_rename_undo_and_redo() {
        let dir = temp_dir("rename-chain");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        let c = dir.join("c.txt");
        fs::write(&a, b"A").expect("a");
        fs::write(&b, b"B").expect("b");
        let pairs = vec![(a.clone(), b.clone()), (b.clone(), c.clone())];

        let renamed = crate::bulk_rename::execute_batch_rename(&pairs).expect("renombrar lote");
        assert_eq!(renamed.len(), 2);
        assert!(!a.exists());
        assert_eq!(fs::read(&b).expect("b"), b"A");
        assert_eq!(fs::read(&c).expect("c"), b"B");

        let undo = execute_undo_for_test(UndoAction::RenameBatch { pairs });
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(fs::read(&a).expect("a"), b"A");
        assert_eq!(fs::read(&b).expect("b"), b"B");
        assert!(!c.exists());
        let next = undo.next_action.expect("accion para rehacer");

        let redo = execute_redo_for_test(next);
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert!(!a.exists());
        assert_eq!(fs::read(&b).expect("b"), b"A");
        assert_eq!(fs::read(&c).expect("c"), b"B");

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn copy_file_and_non_empty_dir_undo_and_redo() {
        let dir = temp_dir("copy");
        let source_file = dir.join("origen.txt");
        let source_dir = dir.join("carpeta_origen");
        let dest_file = dir.join("destino.txt");
        let dest_dir = dir.join("carpeta_destino");
        fs::write(&source_file, b"archivo").expect("archivo origen");
        fs::create_dir(&source_dir).expect("carpeta origen");
        fs::write(source_dir.join("interno.txt"), b"interno").expect("archivo interno");
        fs::copy(&source_file, &dest_file).expect("copiar archivo");
        fs_ops::copy_path_no_overwrite(&source_dir, &dest_dir).expect("copiar carpeta");

        let action = UndoAction::CopyBatch {
            entries: vec![
                (Some(source_file.clone()), dest_file.clone()),
                (Some(source_dir.clone()), dest_dir.clone()),
            ],
        };
        let undo = execute_undo_for_test(action);
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(undo.affected_count, 2);
        assert!(!dest_file.exists());
        assert!(!dest_dir.exists());
        assert!(source_file.exists());
        assert!(source_dir.exists());
        let next = undo.next_action.expect("accion para rehacer");

        let redo = execute_redo_for_test(next);
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert_eq!(redo.affected_count, 2);
        assert_eq!(fs::read(&dest_file).expect("copia archivo"), b"archivo");
        assert_eq!(
            fs::read(dest_dir.join("interno.txt")).expect("copia interna"),
            b"interno"
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn create_folder_and_file_undo_protects_non_empty() {
        let dir = temp_dir("create-protect");
        let empty_dir = dir.join("vacia");
        let empty_file = dir.join("vacio.txt");
        let filled_dir = dir.join("con-contenido");
        fs::create_dir(&empty_dir).expect("carpeta vacia");
        fs::write(&empty_file, b"").expect("archivo vacio");
        fs::create_dir(&filled_dir).expect("carpeta con contenido");
        fs::write(filled_dir.join("dentro.txt"), b"no borrar").expect("archivo interno");

        let action = UndoAction::CreateBatch {
            entries: vec![
                CreateEntry {
                    path: empty_dir.clone(),
                    is_dir: true,
                },
                CreateEntry {
                    path: empty_file.clone(),
                    is_dir: false,
                },
                CreateEntry {
                    path: filled_dir.clone(),
                    is_dir: true,
                },
            ],
        };
        let undo = execute_undo_for_test(action);
        assert!(undo.error.is_none(), "{:?}", undo.error);
        assert_eq!(undo.affected_count, 2);
        assert_eq!(undo.partial_errors.len(), 1);
        assert!(!empty_dir.exists());
        assert!(!empty_file.exists());
        assert!(filled_dir.exists());
        assert_eq!(
            fs::read(filled_dir.join("dentro.txt")).expect("archivo interno"),
            b"no borrar"
        );

        let redo = execute_redo_for_test(UndoAction::CreateBatch {
            entries: vec![
                CreateEntry {
                    path: empty_dir.clone(),
                    is_dir: true,
                },
                CreateEntry {
                    path: empty_file.clone(),
                    is_dir: false,
                },
            ],
        });
        assert!(redo.error.is_none(), "{:?}", redo.error);
        assert!(empty_dir.is_dir());
        assert!(empty_file.is_file());

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn undo_move_never_overwrites_existing_source() {
        let dir = temp_dir("move-no-overwrite");
        let origin = dir.join("origen");
        let destination = dir.join("destino");
        fs::create_dir(&origin).expect("origen");
        fs::create_dir(&destination).expect("destino");
        let original = origin.join("a.txt");
        let moved = destination.join("a.txt");
        fs::write(&original, b"original").expect("original");
        fs::rename(&original, &moved).expect("mover");
        fs::write(&original, b"nuevo").expect("nuevo origen");

        let outcome = execute_undo_for_test(UndoAction::MoveBatch {
            pairs: vec![(original.clone(), moved.clone())],
        });
        assert!(outcome.error.is_some());
        assert_eq!(outcome.affected_count, 0);
        assert_eq!(fs::read(&original).expect("origen nuevo"), b"nuevo");
        assert_eq!(fs::read(&moved).expect("destino intacto"), b"original");

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn undo_history_clears_redo_on_new_record_and_respects_limit() {
        let mut history = UndoHistory::new();
        let action = |index: usize| UndoAction::CreateBatch {
            entries: vec![CreateEntry {
                path: PathBuf::from(format!("item-{index}.txt")),
                is_dir: false,
            }],
        };

        for index in 0..HISTORY_LIMIT + 5 {
            history.record(action(index));
        }
        assert_eq!(history.undo_len(), HISTORY_LIMIT);
        assert_eq!(history.peek_undo(), Some(&action(HISTORY_LIMIT + 4)));

        let popped = history.pop_undo().expect("deshacer");
        history.push_redo(popped.clone());
        assert_eq!(history.redo_len(), 1);
        assert_eq!(history.peek_redo(), Some(&popped));

        history.push_undo_restored(popped.clone());
        assert_eq!(history.redo_len(), 1);
        assert_eq!(history.undo_len(), HISTORY_LIMIT);

        history.record(action(999));
        assert_eq!(history.redo_len(), 0);
        assert_eq!(history.undo_len(), HISTORY_LIMIT);

        // Restaurar tras error no debe perder la pila de rehacer.
        for index in 0..HISTORY_LIMIT {
            history.push_redo(action(10_000 + index));
        }
        assert_eq!(history.redo_len(), HISTORY_LIMIT);
        history.push_undo_restored(action(20_000));
        assert_eq!(history.redo_len(), HISTORY_LIMIT);
    }

    #[test]
    fn copy_batch_can_redo_flags_virtual_entries_as_non_redoable() {
        let virtual_only = UndoAction::CopyBatch {
            entries: vec![(None, PathBuf::from("a.txt"))],
        };
        assert!(!virtual_only.can_redo());
        let backed = UndoAction::CopyBatch {
            entries: vec![
                (None, PathBuf::from("a.txt")),
                (Some(PathBuf::from("src.txt")), PathBuf::from("b.txt")),
            ],
        };
        assert!(backed.can_redo());
        assert_eq!(backed.kind(), UndoActionKind::Copy);
        assert_eq!(backed.item_count(), 2);
    }
}
