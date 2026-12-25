//! Observador de directorios visibles con debounce de 160 ms.
//!
//! La UI solo envía la lista deseada por un canal. El hilo dedicado es quien
//! comprueba `is_dir`, registra y retira las rutas del sistema de notificación.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use notify_debouncer_mini::{
    DebounceEventResult, DebouncedEventBatch, new_debouncer, notify::RecursiveMode,
};

use crate::network;
use crate::util::{path_is_within, same_path};

const WATCH_DEBOUNCE: Duration = Duration::from_millis(160);

pub struct FileWatcher {
    path_tx: Sender<(Vec<PathBuf>, HashSet<char>)>,
    receiver: Receiver<DebounceEventResult>,
    watched: Vec<PathBuf>,
    remote_drives: HashSet<char>,
    dirty: bool,
}

impl FileWatcher {
    pub fn new(ctx: &eframe::egui::Context) -> Result<Self, String> {
        let (event_sender, receiver) = mpsc::channel();
        let (path_tx, path_rx) = mpsc::channel::<(Vec<PathBuf>, HashSet<char>)>();
        let repaint_ctx = ctx.clone();

        thread::Builder::new()
            .name("yex-watcher".to_owned())
            .spawn(move || {
                let debouncer = new_debouncer(WATCH_DEBOUNCE, move |result| {
                    let _ = event_sender.send(result);
                    repaint_ctx.request_repaint();
                });
                let mut debouncer = match debouncer {
                    Ok(debouncer) => debouncer,
                    Err(err) => {
                        eprintln!("yex: no se pudo iniciar el observador de archivos: {err}");
                        return;
                    }
                };

                let mut watched: Vec<PathBuf> = Vec::new();
                while let Ok((desired, remote_drives)) = path_rx.recv() {
                    // Todo el trabajo pesado (stat, watch, unwatch) ocurre aquí,
                    // nunca en el hilo que pinta la interfaz.
                    let wanted: Vec<PathBuf> = filter_watched_paths(&desired, &remote_drives)
                        .into_iter()
                        .filter(|path| path.is_dir())
                        .collect();
                    let watcher = debouncer.watcher();

                    for path in &watched {
                        if !wanted.iter().any(|candidate| same_path(candidate, path)) {
                            let _ = watcher.unwatch(path);
                        }
                    }
                    for path in &wanted {
                        if !watched.iter().any(|existing| same_path(existing, path))
                            && let Err(err) = watcher.watch(path, RecursiveMode::NonRecursive)
                        {
                            eprintln!("yex: no se pudo vigilar «{}»: {err}", path.display());
                        }
                    }

                    watched = wanted;
                }
            })
            .map_err(|err| format!("no se pudo iniciar el hilo del observador: {err}"))?;

        Ok(Self {
            path_tx,
            receiver,
            watched: Vec::new(),
            remote_drives: HashSet::new(),
            dirty: false,
        })
    }

    /// Actualiza las letras de unidad remotas conocidas.
    pub fn set_network_drives(&mut self, remote_drives: HashSet<char>) {
        if self.remote_drives == remote_drives {
            return;
        }
        self.remote_drives = remote_drives;
        // Fuerza a reenviar la lista para dejar de vigilar unidades que acaban
        // de identificarse como remotas, incluso si la lista resultante queda vacía.
        self.dirty = true;
    }

    /// Solicita al hilo observador que sincronice los paneles visibles.
    ///
    /// Solo hace trabajo en memoria: filtra rutas UNC/remotas, elimina
    /// duplicados y compara con la lista anterior antes de enviar el mensaje.
    pub fn update_paths(&mut self, desired: &[PathBuf]) {
        let wanted = filter_watched_paths(desired, &self.remote_drives);
        let unchanged = !self.dirty
            && wanted.len() == self.watched.len()
            && wanted.iter().all(|path| {
                self.watched
                    .iter()
                    .any(|existing| same_path(existing, path))
            });
        if unchanged {
            return;
        }

        self.dirty = false;
        self.watched = wanted.clone();
        let _ = self.path_tx.send((wanted, self.remote_drives.clone()));
    }

    /// Devuelve los directorios vigilados afectados por cambios pendientes.
    pub fn poll(&mut self) -> Vec<PathBuf> {
        let mut affected: Vec<PathBuf> = Vec::new();

        while let Ok(result) = self.receiver.try_recv() {
            match result {
                Ok(DebouncedEventBatch::Events(events)) => {
                    for event in events {
                        for root in &self.watched {
                            if path_is_within(&event.path, root)
                                && !affected.iter().any(|existing| same_path(existing, root))
                            {
                                affected.push(root.clone());
                            }
                        }
                    }
                }
                Ok(DebouncedEventBatch::Rescan) => {
                    for root in &self.watched {
                        if !affected.iter().any(|existing| same_path(existing, root)) {
                            affected.push(root.clone());
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    eprintln!("yex: error del observador de archivos: {err}");
                }
            }
        }

        affected
    }
}

/// Rutas que nunca deben llegar al observador: UNC y unidades remotas.
fn filter_watched_paths(desired: &[PathBuf], remote_drives: &HashSet<char>) -> Vec<PathBuf> {
    let mut wanted: Vec<PathBuf> = Vec::with_capacity(desired.len());
    for path in desired {
        if network::is_network_path(path, remote_drives)
            || wanted.iter().any(|existing| same_path(existing, path))
        {
            continue;
        }
        wanted.push(path.clone());
    }
    wanted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unc_paths_are_never_watched() {
        let wanted = filter_watched_paths(
            &[
                PathBuf::from(r"\\servidor\recurso"),
                PathBuf::from(r"C:\temp"),
                PathBuf::from(r"Y:\carpeta"),
            ],
            &['Y'].into_iter().collect(),
        );

        assert_eq!(wanted, vec![PathBuf::from(r"C:\temp")]);
    }

    #[test]
    fn watcher_detects_debounced_file_change_and_pauses_on_virtual_view() {
        let dir = std::env::temp_dir().join(format!(
            "yex-watcher-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let ctx = eframe::egui::Context::default();
        let mut watcher = FileWatcher::new(&ctx).expect("create file watcher");
        watcher.update_paths(std::slice::from_ref(&dir));
        // Da margen al hilo worker para registrar el directorio.
        std::thread::sleep(Duration::from_millis(120));

        let sample = dir.join("created.txt");
        std::fs::write(&sample, b"hello").expect("write temp file");

        let mut detected = false;
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(80));
            let affected = watcher.poll();
            if affected.iter().any(|path| same_path(path, &dir)) {
                detected = true;
                break;
            }
        }
        assert!(detected, "expected debounced change event for watched directory");

        // Simula cambio a vista virtual (Papelera / .zip): lista vacía detiene el watcher.
        watcher.update_paths(&[]);
        std::thread::sleep(Duration::from_millis(120));
        let _ = watcher.poll();

        std::fs::write(dir.join("ignored.txt"), b"ignored").expect("write second temp file");
        std::thread::sleep(Duration::from_millis(450));
        assert!(
            watcher.poll().is_empty(),
            "virtual view should not receive local folder events"
        );

        drop(watcher);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_coalesces_burst_of_200_files() {
        let dir = std::env::temp_dir().join(format!(
            "yex-watcher-burst-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let ctx = eframe::egui::Context::default();
        let mut watcher = FileWatcher::new(&ctx).expect("create file watcher");
        watcher.update_paths(std::slice::from_ref(&dir));
        // Da margen al hilo worker para registrar el directorio.
        std::thread::sleep(Duration::from_millis(120));

        for index in 0..200 {
            let path = dir.join(format!("burst_{index:03}.txt"));
            std::fs::write(&path, b"x").expect("write burst file");
        }

        let deadline = std::time::Instant::now() + Duration::from_millis(700);
        let mut notified_directory = false;
        let mut batch_count = 0usize;
        while std::time::Instant::now() < deadline {
            let affected = watcher.poll();
            if !affected.is_empty() {
                batch_count += 1;
                if affected.iter().any(|path| same_path(path, &dir)) {
                    notified_directory = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(
            notified_directory,
            "expected at least one notification for watched directory"
        );
        assert!(batch_count >= 1, "expected at least one notification batch");
        assert!(
            batch_count <= 15,
            "expected coalesced notification batches, got {batch_count}"
        );

        drop(watcher);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
