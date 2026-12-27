//! Historial persistente de carpetas y archivos recientes en `%APPDATA%\yex\recent.json`.
//!
//! Todas las lecturas y escrituras se ejecutan en segundo plano (0 I/O en el hilo de UI).

use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::thread;

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::config::{RecentRetention, config_path};
use crate::fs_ops::FsMessage;
use crate::network;
use crate::undo::unix_now;
use crate::util::same_path;

/// Techo de seguridad de entradas persistidas en `recent.json`.
pub const MAX_RECENT_ENTRIES: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub last_used: u64,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentHistory {
    entries: VecDeque<RecentEntry>,
}

impl RecentHistory {
    pub fn entries(&self) -> &VecDeque<RecentEntry> {
        &self.entries
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Registra una carpeta o archivo con deduplicación *case-insensitive* y techo de 500 entradas.
    pub fn record(&mut self, path: PathBuf, is_dir: bool, now: u64) {
        if path.as_os_str().is_empty() {
            return;
        }
        if let Some(pos) = self
            .entries
            .iter()
            .position(|existing| same_path(&existing.path, &path))
        {
            self.entries.remove(pos);
        }
        self.entries.push_front(RecentEntry {
            path,
            last_used: now,
            is_dir,
        });
        while self.entries.len() > MAX_RECENT_ENTRIES {
            self.entries.pop_back();
        }
    }

    /// Purga entradas más antiguas que `retention` sin tocar disco ni red.
    pub fn prune(&mut self, retention: RecentRetention, now: u64) {
        let max_age = retention.duration_secs();
        self.entries
            .retain(|entry| now.saturating_sub(entry.last_used) <= max_age);
        while self.entries.len() > MAX_RECENT_ENTRIES {
            self.entries.pop_back();
        }
    }

    /// Elimina rutas UNC y unidades de red (`DRIVE_REMOTE`) usando solo la caché en memoria.
    pub fn retain_local_only(&mut self, remote_drives: &HashSet<char>) {
        self.entries
            .retain(|entry| !network::is_network_path(&entry.path, remote_drives));
    }

    /// Combina entradas cargadas desde disco por detrás de las registradas durante el arranque.
    pub fn merge_loaded(&mut self, loaded: Self, retention: RecentRetention, now: u64) {
        for entry in loaded.entries {
            if now.saturating_sub(entry.last_used) > retention.duration_secs() {
                continue;
            }
            if !self
                .entries
                .iter()
                .any(|existing| same_path(&existing.path, &entry.path))
            {
                self.entries.push_back(entry);
            }
            if self.entries.len() >= MAX_RECENT_ENTRIES {
                break;
            }
        }
        self.prune(retention, now);
    }

    pub fn load_from_path(path: &Path, retention: RecentRetention, now: u64) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let raw: Vec<RecentEntry> = match serde_json::from_str(&text) {
            Ok(entries) => entries,
            Err(err) => {
                eprintln!(
                    "yex: no se pudo leer «{}»: {err}. Se iniciará con historial vacío.",
                    path.display()
                );
                return Self::default();
            }
        };

        let mut history = Self::default();
        let max_age = retention.duration_secs();
        for entry in raw {
            if entry.path.as_os_str().is_empty() {
                continue;
            }
            if now.saturating_sub(entry.last_used) > max_age {
                continue;
            }
            if !history
                .entries
                .iter()
                .any(|existing| same_path(&existing.path, &entry.path))
            {
                history.entries.push_back(entry);
            }
            if history.entries.len() >= MAX_RECENT_ENTRIES {
                break;
            }
        }
        history
    }

    pub fn save_atomic_to_path(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("no se pudo crear «{}»: {err}", parent.display()))?;
        }
        let entries: Vec<&RecentEntry> = self.entries.iter().collect();
        let json = serde_json::to_string(&entries)
            .map_err(|err| format!("no se pudo serializar recientes: {err}"))?;
        write_atomic(path, &json)
    }
}

pub fn now_unix() -> u64 {
    u64::try_from(unix_now()).unwrap_or(0)
}

pub fn recent_path() -> PathBuf {
    config_path().with_file_name("recent.json")
}

/// Carga `recent.json` una sola vez en segundo plano al iniciar la app.
pub fn spawn_load_recent(
    ctx: egui::Context,
    tx: Sender<FsMessage>,
    retention: RecentRetention,
) {
    let _ = thread::Builder::new()
        .name("yex-recent-load".to_owned())
        .spawn(move || {
            let path = recent_path();
            let loaded = RecentHistory::load_from_path(&path, retention, now_unix());
            let _ = tx.send(FsMessage::RecentLoaded(loaded));
            ctx.request_repaint();
        });
}

/// Encola un guardado atómico de `recent.json` en segundo plano.
pub fn save_recent_async(mut history: RecentHistory, retention: RecentRetention) {
    history.prune(retention, now_unix());
    let Some(sender) = writer_sender() else {
        return;
    };
    let _ = sender.send(RecentWrite {
        history,
        done: None,
    });
}

/// Guarda `recent.json` de forma atómica al cerrar, esperando a que finalice.
pub fn save_recent_blocking(mut history: RecentHistory, retention: RecentRetention) {
    history.prune(retention, now_unix());
    let Some(sender) = writer_sender() else {
        return;
    };
    let (done_tx, done_rx) = mpsc::channel();
    if sender
        .send(RecentWrite {
            history,
            done: Some(done_tx),
        })
        .is_ok()
        && let Ok(Err(err)) = done_rx.recv()
    {
        eprintln!("yex: no se pudo guardar recent.json al cerrar: {err}");
    }
}

struct RecentWrite {
    history: RecentHistory,
    done: Option<Sender<Result<(), String>>>,
}

static RECENT_WRITER: OnceLock<Option<Sender<RecentWrite>>> = OnceLock::new();

fn writer_sender() -> Option<&'static Sender<RecentWrite>> {
    RECENT_WRITER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<RecentWrite>();
            thread::Builder::new()
                .name("yex-recent-writer".to_owned())
                .spawn(move || {
                    while let Ok(request) = receiver.recv() {
                        let path = recent_path();
                        let result = request.history.save_atomic_to_path(&path);
                        if let Some(done) = request.done {
                            let _ = done.send(result);
                        } else if let Err(err) = result {
                            eprintln!("yex: no se pudo guardar recent.json: {err}");
                        }
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let temp = path.with_file_name("recent.json.tmp");
    {
        let mut file = File::create(&temp)
            .map_err(|err| format!("no se pudo crear «{}»: {err}", temp.display()))?;
        file.write_all(text.as_bytes())
            .map_err(|err| format!("no se pudo escribir «{}»: {err}", temp.display()))?;
        file.sync_all()
            .map_err(|err| format!("no se pudo sincronizar «{}»: {err}", temp.display()))?;
    }

    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("no se pudo reemplazar «{}»: {err}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_recent_file(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_nanos();
        std::env::temp_dir()
            .join(format!("yex_recent_{name}_{}_{stamp}", std::process::id()))
            .join("recent.json")
    }

    #[test]
    fn deduplicates_case_insensitively_and_moves_to_front() {
        let mut history = RecentHistory::default();
        history.record(PathBuf::from(r"C:\Proyectos\Yex"), true, 100);
        history.record(PathBuf::from(r"C:\Proyectos\Yex\README.md"), false, 110);
        history.record(PathBuf::from(r"c:\proyectos\yex\"), true, 120);

        assert_eq!(history.len(), 2);
        let front = history.entries().front().expect("entrada más reciente");
        assert!(same_path(&front.path, Path::new(r"C:\Proyectos\Yex")));
        assert_eq!(front.last_used, 120);
        assert!(front.is_dir);
    }

    #[test]
    fn enforces_max_500_entries_cap() {
        let mut history = RecentHistory::default();
        for idx in 0..550u64 {
            history.record(PathBuf::from(format!(r"C:\Dir\item_{idx}")), idx % 2 == 0, 1000 + idx);
        }

        assert_eq!(history.len(), MAX_RECENT_ENTRIES);
        assert_eq!(
            history.entries().front().expect("primero").path,
            PathBuf::from(r"C:\Dir\item_549")
        );
        assert_eq!(
            history.entries().back().expect("último").path,
            PathBuf::from(r"C:\Dir\item_50")
        );
    }

    #[test]
    fn prunes_by_retention_1d_1w_1m() {
        let now = 10_000_000u64;
        let mut history = RecentHistory::default();
        history.record(PathBuf::from(r"C:\old_40d.txt"), false, now - 40 * 86_400);
        history.record(PathBuf::from(r"C:\mid_10d.txt"), false, now - 10 * 86_400);
        history.record(PathBuf::from(r"C:\mid_3d.txt"), false, now - 3 * 86_400);
        history.record(PathBuf::from(r"C:\fresh_2h.txt"), false, now - 7_200);

        let mut month = history.clone();
        month.prune(RecentRetention::Month, now);
        assert_eq!(month.len(), 3);

        let mut week = history.clone();
        week.prune(RecentRetention::Week, now);
        assert_eq!(week.len(), 2);

        let mut day = history;
        day.prune(RecentRetention::Day, now);
        assert_eq!(day.len(), 1);
        assert_eq!(
            day.entries().front().expect("fresco").path,
            PathBuf::from(r"C:\fresh_2h.txt")
        );
    }

    #[test]
    fn saves_and_reloads_atomically_from_recent_json() {
        let file = temp_recent_file("roundtrip");
        let now = 5_000_000u64;
        let mut history = RecentHistory::default();
        history.record(PathBuf::from(r"E:\Docs\expired.txt"), false, now - 10 * 86_400);
        history.record(PathBuf::from(r"E:\Docs\active"), true, now - 60);
        history.record(PathBuf::from(r"E:\Docs\notes.md"), false, now - 10);

        history.save_atomic_to_path(&file).expect("guardar recent.json");
        assert!(!file.with_file_name("recent.json.tmp").exists());

        let reloaded = RecentHistory::load_from_path(&file, RecentRetention::Week, now);
        assert_eq!(reloaded.len(), 2);
        assert_eq!(reloaded.entries()[0].path, PathBuf::from(r"E:\Docs\notes.md"));
        assert!(!reloaded.entries()[0].is_dir);
        assert_eq!(reloaded.entries()[1].path, PathBuf::from(r"E:\Docs\active"));
        assert!(reloaded.entries()[1].is_dir);

        if let Some(parent) = file.parent() {
            fs::remove_dir_all(parent).ok();
        }
    }

    #[test]
    fn excludes_unc_and_remote_drive_paths_when_local_only() {
        let mut history = RecentHistory::default();
        let remote_drives: HashSet<char> = ['Y', 'Z'].into_iter().collect();
        history.record(PathBuf::from(r"C:\Local\doc.txt"), false, 100);
        history.record(PathBuf::from(r"\\nas\share\video.mp4"), false, 110);
        history.record(PathBuf::from(r"Y:\mapped\project"), true, 120);
        history.record(PathBuf::from(r"E:\DevelopProjects\yex"), true, 130);

        history.retain_local_only(&remote_drives);

        assert_eq!(history.len(), 2);
        assert!(
            history
                .entries()
                .iter()
                .all(|e| !network::is_network_path(&e.path, &remote_drives))
        );
    }

    #[test]
    fn recent_and_pinned_paths_on_sleeping_drive_do_not_trigger_disk_io() {
        let file = temp_recent_file("sleeping_drive");
        let parent = file.parent().expect("carpeta temporal");
        fs::create_dir_all(parent).expect("crear carpeta temporal");
        let now = 5_000_000u64;
        let entries = vec![RecentEntry {
            path: PathBuf::from(r"F:\odrive\doc.txt"),
            last_used: now - 10,
            is_dir: false,
        }];
        let json = serde_json::to_string(&entries).expect("serializar recientes");
        fs::write(&file, json).expect("escribir recientes");

        let loaded = RecentHistory::load_from_path(&file, RecentRetention::Month, now);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.entries()[0].path, PathBuf::from(r"F:\odrive\doc.txt"));
        assert!(!loaded.entries()[0].is_dir);

        fs::remove_dir_all(parent).ok();
    }
}
