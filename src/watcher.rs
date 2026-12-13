//! Observador de directorios visibles con debounce de 300 ms.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use notify_debouncer_mini::{
    DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer,
    notify::{RecommendedWatcher, RecursiveMode},
};

use crate::network;
use crate::util::{path_is_within, same_path};

const WATCH_DEBOUNCE: Duration = Duration::from_millis(300);

pub struct FileWatcher {
    debouncer: Debouncer<RecommendedWatcher>,
    receiver: Receiver<DebounceEventResult>,
    watched: Vec<PathBuf>,
}

impl FileWatcher {
    pub fn new(ctx: &eframe::egui::Context) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        let debouncer = new_debouncer(WATCH_DEBOUNCE, move |result| {
            let _ = sender.send(result);
            repaint_ctx.request_repaint();
        })
        .map_err(|err| format!("no se pudo iniciar el observador de archivos: {err}"))?;

        Ok(Self {
            debouncer,
            receiver,
            watched: Vec::new(),
        })
    }

    /// Sincroniza los directorios vigilados con los paneles visibles.
    pub fn update_paths(&mut self, desired: &[PathBuf]) {
        let mut wanted: Vec<PathBuf> = Vec::with_capacity(desired.len());
        for path in desired {
            if network::is_unc_path(path)
                || !path.is_dir()
                || wanted.iter().any(|existing| same_path(existing, path))
            {
                continue;
            }
            wanted.push(path.clone());
        }

        let watcher = self.debouncer.watcher();
        for path in &self.watched {
            if !wanted.iter().any(|desired| same_path(desired, path)) {
                let _ = watcher.unwatch(path);
            }
        }
        for path in &wanted {
            if !self
                .watched
                .iter()
                .any(|existing| same_path(existing, path))
                && let Err(err) = watcher.watch(path, RecursiveMode::NonRecursive)
            {
                eprintln!("hexplorer: no se pudo vigilar «{}»: {err}", path.display());
            }
        }

        self.watched = wanted;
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
