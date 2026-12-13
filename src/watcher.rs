//! Observador de directorios visibles con debounce de 300 ms.
//!
//! La UI solo envía la lista deseada por un canal. El hilo dedicado es quien
//! comprueba `is_dir`, registra y retira las rutas del sistema de notificación.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use notify_debouncer_mini::{
    DebounceEventResult, DebouncedEventBatch, new_debouncer, notify::RecursiveMode,
};

use crate::network;
use crate::util::{path_is_within, same_path};

const WATCH_DEBOUNCE: Duration = Duration::from_millis(300);

pub struct FileWatcher {
    path_tx: Sender<Vec<PathBuf>>,
    receiver: Receiver<DebounceEventResult>,
    watched: Vec<PathBuf>,
}

impl FileWatcher {
    pub fn new(ctx: &eframe::egui::Context) -> Result<Self, String> {
        let (event_sender, receiver) = mpsc::channel();
        let (path_tx, path_rx) = mpsc::channel::<Vec<PathBuf>>();
        let repaint_ctx = ctx.clone();

        thread::Builder::new()
            .name("hexplorer-watcher".to_owned())
            .spawn(move || {
                let debouncer = new_debouncer(WATCH_DEBOUNCE, move |result| {
                    let _ = event_sender.send(result);
                    repaint_ctx.request_repaint();
                });
                let mut debouncer = match debouncer {
                    Ok(debouncer) => debouncer,
                    Err(err) => {
                        eprintln!("hexplorer: no se pudo iniciar el observador de archivos: {err}");
                        return;
                    }
                };

                let mut watched: Vec<PathBuf> = Vec::new();
                while let Ok(desired) = path_rx.recv() {
                    // Todo el trabajo pesado (stat, watch, unwatch) ocurre aquí,
                    // nunca en el hilo que pinta la interfaz.
                    let wanted: Vec<PathBuf> = filter_watched_paths(&desired)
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
                            eprintln!("hexplorer: no se pudo vigilar «{}»: {err}", path.display());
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
        })
    }

    /// Solicita al hilo observador que sincronice los paneles visibles.
    ///
    /// Solo hace trabajo en memoria: filtra rutas UNC, elimina duplicados y
    /// compara con la lista anterior antes de enviar el mensaje.
    pub fn update_paths(&mut self, desired: &[PathBuf]) {
        let wanted = filter_watched_paths(desired);
        let unchanged = wanted.len() == self.watched.len()
            && wanted.iter().all(|path| {
                self.watched
                    .iter()
                    .any(|existing| same_path(existing, path))
            });
        if unchanged {
            return;
        }

        self.watched = wanted.clone();
        let _ = self.path_tx.send(wanted);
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
                    eprintln!("hexplorer: error del observador de archivos: {err}");
                }
            }
        }

        affected
    }
}

/// Rutas que nunca deben llegar al observador: las UNC se ignoran siempre.
fn filter_watched_paths(desired: &[PathBuf]) -> Vec<PathBuf> {
    let mut wanted: Vec<PathBuf> = Vec::with_capacity(desired.len());
    for path in desired {
        if network::is_unc_path(path) || wanted.iter().any(|existing| same_path(existing, path)) {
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
        let wanted = filter_watched_paths(&[
            PathBuf::from(r"\\servidor\recurso"),
            PathBuf::from(r"C:\temp"),
        ]);

        assert_eq!(wanted, vec![PathBuf::from(r"C:\temp")]);
    }
}
