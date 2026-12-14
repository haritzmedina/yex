//! Búsqueda recursiva asíncrona y cancelable usando `ignore`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;

use crate::fs_ops::{self, EntryInfo, VisibilityOptions};

const MAX_RESULTS: usize = 50_000;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

/// Límite visible en la interfaz cuando una búsqueda se trunca.
pub fn result_limit() -> usize {
    MAX_RESULTS
}

#[derive(Debug)]
pub enum SearchMessage {
    Progress {
        tab_id: u64,
        request_id: u64,
        found: usize,
    },
    Finished {
        tab_id: u64,
        request_id: u64,
        result: Result<SearchOutcome, String>,
    },
}

#[derive(Debug)]
pub struct SearchOutcome {
    pub entries: Vec<EntryInfo>,
    pub truncated: bool,
    pub errors: usize,
}

/// Compila un patrón glob insensible a mayúsculas si la consulta tiene comodines.
pub fn glob_matcher(query: &str) -> Option<GlobMatcher> {
    if !query.contains(['*', '?']) {
        return None;
    }

    GlobBuilder::new(query)
        .case_insensitive(true)
        .backslash_escape(false)
        .literal_separator(false)
        .build()
        .ok()
        .map(|glob| glob.compile_matcher())
}

pub struct SearchTask {
    pub tab_id: u64,
    pub request_id: u64,
    pub root: PathBuf,
    pub query: String,
    pub visibility: VisibilityOptions,
    pub cancel: Arc<AtomicBool>,
}

/// Lanza una búsqueda recursiva. El token de cancelación permite detener el
/// recorrido cuando cambia la consulta, la carpeta o se cierra la pestaña.
pub fn spawn_search(ctx: egui::Context, tx: Sender<SearchMessage>, task: SearchTask) {
    thread::spawn(move || {
        let result = run_search(&ctx, &tx, &task);

        if let Some(result) = result {
            let _ = tx.send(SearchMessage::Finished {
                tab_id: task.tab_id,
                request_id: task.request_id,
                result,
            });
            ctx.request_repaint();
        }
    });
}

fn run_search(
    ctx: &egui::Context,
    tx: &Sender<SearchMessage>,
    task: &SearchTask,
) -> Option<Result<SearchOutcome, String>> {
    let tab_id = task.tab_id;
    let request_id = task.request_id;
    let mut last_progress = Instant::now();

    run_search_inner(
        &task.root,
        &task.query,
        task.visibility,
        MAX_RESULTS,
        task.cancel.as_ref(),
        |found| {
            if last_progress.elapsed() >= PROGRESS_INTERVAL {
                last_progress = Instant::now();
                let _ = tx.send(SearchMessage::Progress {
                    tab_id,
                    request_id,
                    found,
                });
                ctx.request_repaint();
            }
        },
    )
}

/// Ejecuta una búsqueda completa desde el hilo que llama. La usa el modo CLI.
pub fn search_blocking(
    root: &Path,
    query: &str,
    visibility: VisibilityOptions,
    max_results: usize,
) -> Result<SearchOutcome, String> {
    let cancel = AtomicBool::new(false);
    run_search_inner(root, query, visibility, max_results.max(1), &cancel, |_| {})
        .ok_or_else(|| "La búsqueda se canceló.".to_owned())?
}

fn run_search_inner(
    root: &Path,
    query: &str,
    visibility: VisibilityOptions,
    max_results: usize,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(usize),
) -> Option<Result<SearchOutcome, String>> {
    let query = query.trim();
    if query.is_empty() {
        return Some(Err("La búsqueda está vacía.".to_owned()));
    }

    let metadata = match fs::metadata(root) {
        Ok(metadata) => metadata,
        Err(err) => {
            return Some(Err(format!(
                "No se pudo acceder a «{}»: {err}",
                root.display()
            )));
        }
    };
    if !metadata.is_dir() {
        return Some(Err("La búsqueda debe comenzar en una carpeta.".to_owned()));
    }

    let query_lower = query.to_lowercase();
    let glob = glob_matcher(query);
    let mut entries = Vec::new();
    let mut errors = 0usize;
    let mut truncated = false;

    let mut builder = WalkBuilder::new(root);
    builder.hidden(!visibility.show_hidden);
    if !visibility.show_hidden || !visibility.show_system {
        builder.filter_entry(move |entry| {
            entry.depth() == 0 || fs_ops::path_visible(entry.path(), visibility)
        });
    }

    for result in builder.build() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }

        let entry = match result {
            Ok(entry) => entry,
            Err(_) => {
                errors = errors.saturating_add(1);
                continue;
            }
        };

        let path = entry.path();
        if path == root {
            continue;
        }
        let Some(file_name) = path.file_name() else {
            continue;
        };

        let name = file_name.to_string_lossy();
        let matches = if let Some(glob) = &glob {
            glob.is_match(name.as_ref())
        } else {
            name.to_lowercase().contains(&query_lower)
        };
        if !matches {
            continue;
        }

        match fs_ops::make_entry_info(path.to_path_buf()) {
            Ok(mut info) => {
                info.relative_location = Some(relative_location(path, root));
                entries.push(info);
            }
            Err(_) => {
                errors = errors.saturating_add(1);
                continue;
            }
        }

        on_progress(entries.len());

        if entries.len() >= max_results {
            truncated = true;
            break;
        }
    }

    Some(Ok(SearchOutcome {
        entries,
        truncated,
        errors,
    }))
}

fn relative_location(path: &Path, root: &Path) -> String {
    let Some(parent) = path.parent() else {
        return ".".to_owned();
    };

    match parent.strip_prefix(root) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative.display().to_string(),
        _ => ".".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "yex_search_test_{label}_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&path).expect("crear temporal");
        path
    }

    fn task(root: PathBuf, query: &str, cancel: Arc<AtomicBool>) -> SearchTask {
        SearchTask {
            tab_id: 1,
            request_id: 1,
            root,
            query: query.to_owned(),
            visibility: VisibilityOptions::default(),
            cancel,
        }
    }

    #[test]
    fn finds_matching_files_and_directories() {
        let root = temp_dir("match");
        fs::create_dir_all(root.join("subcarpeta")).expect("subcarpeta");
        fs::write(root.join("nota.txt"), b"hola").expect("nota");
        fs::write(root.join("subcarpeta").join("otra_nota.txt"), b"adios").expect("otra");
        fs::write(root.join("subcarpeta").join("ignorar.bin"), b"x").expect("bin");

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = run_search(&ctx, &tx, &task(root.clone(), "nota", cancel))
            .expect("no cancelada")
            .expect("búsqueda válida");

        let mut names: Vec<_> = outcome
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, vec!["nota.txt", "otra_nota.txt"]);
        let nested = outcome
            .entries
            .iter()
            .find(|entry| entry.name == "otra_nota.txt")
            .expect("archivo anidado");
        assert_eq!(nested.relative_location.as_deref(), Some("subcarpeta"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn cancellation_stops_the_search() {
        let root = temp_dir("cancel");
        fs::write(root.join("nota.txt"), b"hola").expect("nota");
        let cancel = Arc::new(AtomicBool::new(true));

        let ctx = egui::Context::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        assert!(run_search(&ctx, &tx, &task(root.clone(), "nota", cancel)).is_none());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn wildcard_patterns_are_case_insensitive() {
        let glob = glob_matcher("*.Mp3").expect("glob válido");
        assert!(glob.is_match("cancion.mp3"));
        assert!(glob.is_match("OTRA.MP3"));
        assert!(!glob.is_match("cancion.wav"));

        assert!(glob_matcher("informe_*.pdf").is_some());
        assert!(glob_matcher("sin_comodines").is_none());
    }
}
