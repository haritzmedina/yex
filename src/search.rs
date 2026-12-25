//! Búsqueda recursiva asíncrona y cancelable usando `ignore`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use globset::{GlobBuilder, GlobMatcher};
use ignore::{WalkBuilder, WalkState};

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
    on_progress: impl FnMut(usize) + Send,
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

    let threads = thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);

    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(false)
        .hidden(false)
        .follow_links(false)
        .threads(threads);

    let collected = Mutex::new(Vec::<EntryInfo>::new());
    let found_count = AtomicUsize::new(0);
    let error_count = AtomicUsize::new(0);
    let truncated = AtomicBool::new(false);
    let progress_cb = Mutex::new(on_progress);
    let check_visibility = !visibility.show_hidden || !visibility.show_system;

    struct LocalBatch<'a> {
        entries: Vec<EntryInfo>,
        collected: &'a Mutex<Vec<EntryInfo>>,
    }

    impl Drop for LocalBatch<'_> {
        fn drop(&mut self) {
            if !self.entries.is_empty()
                && let Ok(mut guard) = self.collected.lock()
            {
                guard.append(&mut self.entries);
            }
        }
    }

    builder.build_parallel().run(|| {
        let mut local = LocalBatch {
            entries: Vec::new(),
            collected: &collected,
        };
        let query_lower = &query_lower;
        let glob = &glob;
        let found_count = &found_count;
        let error_count = &error_count;
        let truncated = &truncated;
        let progress_cb = &progress_cb;

        Box::new(move |result| {
            if cancel.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }

            let entry = match result {
                Ok(entry) => entry,
                Err(_) => {
                    error_count.fetch_add(1, Ordering::Relaxed);
                    return WalkState::Continue;
                }
            };

            let depth = entry.depth();
            if depth == 0 {
                return WalkState::Continue;
            }

            let metadata = match entry.metadata() {
                Ok(meta) => meta,
                Err(_) => {
                    error_count.fetch_add(1, Ordering::Relaxed);
                    return WalkState::Continue;
                }
            };

            if fs_ops::is_dir_reparse_point(&metadata) {
                return WalkState::Skip;
            }

            let path = entry.path();

            if check_visibility && !fs_ops::metadata_visible(&metadata, visibility) {
                return if metadata.is_dir() {
                    WalkState::Skip
                } else {
                    WalkState::Continue
                };
            }

            let Some(file_name) = path.file_name() else {
                return WalkState::Continue;
            };

            let name = file_name.to_string_lossy();
            let matches = if let Some(glob) = glob {
                glob.is_match(name.as_ref())
            } else {
                name.to_lowercase().contains(query_lower)
            };
            if !matches {
                return WalkState::Continue;
            }

            let prev = found_count.fetch_add(1, Ordering::Relaxed);
            if prev >= max_results {
                truncated.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }

            let mut info =
                fs_ops::entry_info_from_metadata(path.to_path_buf(), name.into_owned(), &metadata);
            info.relative_location = Some(relative_location(path, root));
            local.entries.push(info);

            if local.entries.len() >= 32 {
                if let Ok(mut guard) = local.collected.lock() {
                    guard.append(&mut local.entries);
                }
                if let Ok(mut cb) = progress_cb.try_lock() {
                    cb(prev + 1);
                }
            }

            if prev + 1 >= max_results {
                truncated.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }

            WalkState::Continue
        })
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let mut entries = collected.into_inner().unwrap_or_default();
    if entries.len() > max_results {
        entries.truncate(max_results);
        truncated.store(true, Ordering::Relaxed);
    }

    Some(Ok(SearchOutcome {
        entries,
        truncated: truncated.load(Ordering::Relaxed),
        errors: error_count.load(Ordering::Relaxed),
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

    #[cfg(windows)]
    #[test]
    fn junction_cycles_are_skipped_during_recursive_search() {
        let root = temp_dir("junction_cycle");
        let dir_a = root.join("dir_a");
        let sub = dir_a.join("sub");
        fs::create_dir_all(&sub).expect("crear sub");
        fs::write(dir_a.join("real.txt"), b"real").expect("escribir real");

        let loop_link = sub.join("loop");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&loop_link)
            .arg(&dir_a)
            .status()
            .expect("lanzar mklink");
        assert!(status.success(), "no se pudo crear la junction de ciclo");

        let started = Instant::now();
        let outcome = search_blocking(&dir_a, "real", VisibilityOptions::default(), 100)
            .expect("búsqueda válida");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "la búsqueda tardó demasiado con un ciclo de junctions"
        );
        assert!(!outcome.truncated);
        assert_eq!(outcome.entries.len(), 1);
        assert_eq!(outcome.entries[0].name, "real.txt");
        assert!(!outcome.entries[0].path.to_string_lossy().contains(r"\\?\"));

        fs_ops::remove_any_path(&loop_link).ok();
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
