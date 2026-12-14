//! Estado y lógica no visual de las pestañas.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Modifiers};
use globset::GlobMatcher;

use crate::config::{ColumnSettings, ViewMode};
use crate::fs_ops::EntryInfo;
use crate::i18n::Lang;
use crate::integrations::{AvailableIntegrations, IntegrationAction};
use crate::search;
use crate::util::same_path;

const TYPE_AHEAD_TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Debug)]
pub(crate) enum TabAction {
    Open {
        path: PathBuf,
        is_dir: bool,
    },
    Retry,
    Context(ContextAction),
    SetColumns(ColumnSettings),
    Drop {
        source_tab_id: u64,
        paths: Vec<PathBuf>,
        target_dir: PathBuf,
        copy: bool,
    },
    ExternalDrop {
        paths: Vec<PathBuf>,
        target_dir: PathBuf,
        copy: bool,
    },
}

#[derive(Debug)]
pub(crate) enum ContextAction {
    Open {
        path: PathBuf,
        is_dir: bool,
    },
    Copy(Vec<PathBuf>),
    Cut(Vec<PathBuf>),
    Paste {
        target_dir: PathBuf,
    },
    Rename {
        path: PathBuf,
    },
    CopyPath(Vec<PathBuf>),
    Integration(IntegrationAction),
    Delete {
        paths: Vec<PathBuf>,
        permanent: bool,
    },
    NewFolder {
        parent: PathBuf,
    },
    NewNotepadFile {
        parent: PathBuf,
    },
    OpenNewTab {
        path: PathBuf,
    },
    TogglePin(PathBuf),
    Properties(PathBuf),
    Refresh,
}

pub(crate) struct TabUiOptions<'a> {
    pub(crate) has_clipboard: bool,
    pub(crate) hide_known_extensions: bool,
    pub(crate) view_mode: ViewMode,
    pub(crate) columns: &'a ColumnSettings,
    pub(crate) pinned: &'a HashSet<String>,
    pub(crate) integrations: &'a AvailableIntegrations,
    pub(crate) lang: Lang,
}

#[derive(Default)]
pub(crate) struct SearchState {
    pub(crate) active: bool,
    pub(crate) loading: bool,
    pub(crate) found: usize,
    pub(crate) errors: usize,
    pub(crate) truncated: bool,
    pub(crate) error: Option<String>,
    pub(crate) request_id: Option<u64>,
    pub(crate) started_query: String,
    pub(crate) pending_query: Option<String>,
    pub(crate) pending_since: Option<Instant>,
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    pub(crate) results: Vec<EntryInfo>,
}

pub(crate) struct Marquee {
    pub(crate) start: egui::Pos2,
    pub(crate) current: egui::Pos2,
    pub(crate) dragging: bool,
    pub(crate) base: Option<HashSet<PathBuf>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SortColumn {
    Name,
    Size,
    Modified,
    Created,
    Kind,
}

pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) current_dir: PathBuf,
    pub(crate) path_input: String,
    pub(crate) entries: Vec<EntryInfo>,
    pub(crate) order: Vec<usize>,
    pub(crate) visible: Vec<usize>,
    pub(crate) filter: String,
    pub(crate) filter_lower: String,
    pub(crate) filter_glob: Option<GlobMatcher>,
    pub(crate) sort_column: SortColumn,
    pub(crate) sort_ascending: bool,
    pub(crate) folders_first: bool,
    pub(crate) selected: HashSet<PathBuf>,
    pub(crate) anchor: Option<PathBuf>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) history: Vec<PathBuf>,
    pub(crate) history_index: usize,
    pub(crate) pending_request: Option<u64>,
    pub(crate) scroll_to_selected: bool,
    pub(crate) scroll_to_top: bool,
    pub(crate) focus_path_input: bool,
    pub(crate) path_edit_mode: bool,
    pub(crate) path_select_all: bool,
    pub(crate) filter_focus_input: bool,
    pub(crate) filter_select_all: bool,
    pub(crate) type_ahead: String,
    pub(crate) type_ahead_at: Option<Instant>,
    pub(crate) pending_select: Option<PathBuf>,
    pub(crate) marquee: Option<Marquee>,
    pub(crate) search: SearchState,
}

impl Tab {
    pub(crate) fn new(id: u64, path: PathBuf) -> Self {
        Self {
            id,
            path_input: path.display().to_string(),
            current_dir: path.clone(),
            entries: Vec::new(),
            order: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            filter_lower: String::new(),
            filter_glob: None,
            sort_column: SortColumn::Name,
            sort_ascending: true,
            folders_first: true,
            selected: HashSet::new(),
            anchor: None,
            loading: false,
            error: None,
            history: vec![path],
            history_index: 0,
            pending_request: None,
            scroll_to_selected: false,
            scroll_to_top: false,
            focus_path_input: false,
            path_edit_mode: false,
            path_select_all: false,
            filter_focus_input: false,
            filter_select_all: false,
            type_ahead: String::new(),
            type_ahead_at: None,
            pending_select: None,
            marquee: None,
            search: SearchState::default(),
        }
    }

    pub(crate) fn title(&self) -> String {
        let raw = self
            .current_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.current_dir.display().to_string());

        const MAX_CHARS: usize = 28;
        if raw.chars().count() <= MAX_CHARS {
            raw
        } else {
            let mut title: String = raw.chars().take(MAX_CHARS - 1).collect();
            title.push('…');
            title
        }
    }

    pub(crate) fn set_entries(&mut self, entries: Vec<EntryInfo>) {
        self.entries = entries;
        self.rebuild_order();
        self.rebuild_visible();
    }

    /// Selecciona y hace visible el archivo solicitado al abrir la pestaña.
    pub(crate) fn select_pending(&mut self) {
        let Some(path) = self.pending_select.take() else {
            return;
        };
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let Some(entry) = entries.iter().find(|entry| same_path(&entry.path, &path)) else {
            return;
        };
        self.selected.clear();
        self.selected.insert(entry.path.clone());
        self.anchor = Some(entry.path.clone());
        self.scroll_to_selected = true;
    }

    pub(crate) fn active_entries(&self) -> &[EntryInfo] {
        if self.search.active {
            &self.search.results
        } else {
            &self.entries
        }
    }

    pub(crate) fn cancel_search(&mut self) {
        if let Some(cancel) = self.search.cancel.take() {
            cancel.store(true, AtomicOrdering::Relaxed);
        }
        self.search.loading = false;
    }

    pub(crate) fn set_search_active(&mut self, active: bool) {
        if self.search.active == active {
            return;
        }

        self.cancel_search();
        self.selected.clear();
        self.anchor = None;
        self.scroll_to_selected = false;

        if active {
            self.search = SearchState {
                active: true,
                ..SearchState::default()
            };
            self.filter_lower.clear();
            self.filter_glob = None;
            self.order.clear();
            self.visible.clear();
            self.scroll_to_top = true;
        } else {
            self.search = SearchState::default();
            self.filter_lower = self.filter.to_lowercase();
            self.filter_glob = search::glob_matcher(self.filter.trim());
            self.rebuild_order();
            self.rebuild_visible();
        }
    }

    pub(crate) fn rebuild_order(&mut self) {
        let column = self.sort_column;
        let ascending = self.sort_ascending;
        let folders_first = self.folders_first;
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let order = &mut self.order;

        order.clear();
        order.extend(0..entries.len());
        order.sort_by(|&left, &right| {
            compare_entries(
                &entries[left],
                &entries[right],
                column,
                ascending,
                folders_first,
            )
        });
    }

    pub(crate) fn rebuild_visible(&mut self) {
        self.visible.clear();

        if self.search.active {
            self.visible.extend(self.order.iter().copied());
            return;
        }

        self.visible.reserve(self.order.len());

        if self.filter_lower.is_empty() && self.filter_glob.is_none() {
            self.visible.extend(self.order.iter().copied());
        } else {
            for &index in &self.order {
                let entry = &self.entries[index];
                let matches = if let Some(glob) = &self.filter_glob {
                    glob.is_match(&entry.name)
                } else {
                    entry.name_lower.contains(&self.filter_lower)
                };
                if matches {
                    self.visible.push(index);
                }
            }
        }
    }

    pub(crate) fn apply_filter(&mut self) {
        if self.search.active {
            return;
        }

        self.filter_lower = self.filter.to_lowercase();
        self.filter_glob = search::glob_matcher(self.filter.trim());
        self.rebuild_visible();
        self.prune_selection_to_visible();
    }

    pub(crate) fn prune_selection_to_visible(&mut self) {
        if self.selected.is_empty() {
            self.anchor = None;
            return;
        }

        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let visible_paths: HashSet<&PathBuf> = self
            .visible
            .iter()
            .filter_map(|&index| entries.get(index).map(|entry| &entry.path))
            .collect();

        self.selected.retain(|path| visible_paths.contains(path));
        if self
            .anchor
            .as_ref()
            .is_some_and(|anchor| !self.selected.contains(anchor))
        {
            self.anchor = None;
        }
    }

    pub(crate) fn set_sort(&mut self, column: SortColumn) {
        if self.sort_column == column {
            self.sort_ascending = !self.sort_ascending;
        } else {
            self.sort_column = column;
            self.sort_ascending = true;
        }

        self.rebuild_order();
        self.rebuild_visible();
    }

    pub(crate) fn select_row(&mut self, visible_position: usize, modifiers: Modifiers) {
        let Some(entry_index) = self.visible.get(visible_position).copied() else {
            return;
        };
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let Some(entry) = entries.get(entry_index) else {
            return;
        };
        let path = entry.path.clone();

        if modifiers.shift {
            if let Some(anchor) = self.anchor.clone()
                && let Some(anchor_position) = self
                    .visible
                    .iter()
                    .position(|&index| entries.get(index).is_some_and(|e| e.path == anchor))
            {
                let (start, end) = if anchor_position <= visible_position {
                    (anchor_position, visible_position)
                } else {
                    (visible_position, anchor_position)
                };

                self.selected.clear();
                for &index in &self.visible[start..=end] {
                    if let Some(entry) = entries.get(index) {
                        self.selected.insert(entry.path.clone());
                    }
                }
                return;
            }

            self.selected.clear();
            self.selected.insert(path.clone());
            self.anchor = Some(path);
        } else if modifiers.ctrl {
            if !self.selected.remove(&path) {
                self.selected.insert(path.clone());
            }
            self.anchor = Some(path);
        } else {
            self.selected.clear();
            self.selected.insert(path.clone());
            self.anchor = Some(path);
        }
    }

    pub(crate) fn activate_row(&mut self, visible_position: usize) -> Option<TabAction> {
        let entry_index = *self.visible.get(visible_position)?;
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let entry = entries.get(entry_index)?;
        let path = entry.path.clone();
        let is_dir = entry.is_dir;

        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path.clone());

        Some(TabAction::Open { path, is_dir })
    }

    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }

        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let current_position = self.anchor.as_ref().and_then(|anchor| {
            self.visible.iter().position(|&index| {
                entries
                    .get(index)
                    .is_some_and(|entry| &entry.path == anchor)
            })
        });

        let new_position = match current_position {
            Some(position) => {
                (position as isize + delta).clamp(0, self.visible.len() as isize - 1) as usize
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    self.visible.len() - 1
                }
            }
        };

        let entry_index = self.visible[new_position];
        let Some(entry) = entries.get(entry_index) else {
            return;
        };
        let path = entry.path.clone();
        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path);
        self.scroll_to_selected = true;
    }

    pub(crate) fn select_edge(&mut self, last: bool) {
        if self.visible.is_empty() {
            return;
        }

        let position = if last { self.visible.len() - 1 } else { 0 };
        let entry_index = self.visible[position];
        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let Some(entry) = entries.get(entry_index) else {
            return;
        };
        let path = entry.path.clone();
        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path);
        self.scroll_to_selected = true;
    }

    pub(crate) fn select_all_visible(&mut self) {
        if self.visible.is_empty() {
            return;
        }

        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        self.selected.clear();
        for &index in &self.visible {
            if let Some(entry) = entries.get(index) {
                self.selected.insert(entry.path.clone());
            }
        }

        let anchor_is_visible = self
            .anchor
            .as_ref()
            .is_some_and(|anchor| self.selected.contains(anchor));
        if !anchor_is_visible
            && let Some(entry) = self.visible.first().and_then(|&index| entries.get(index))
        {
            self.anchor = Some(entry.path.clone());
        }
    }

    pub(crate) fn selected_paths(&self) -> Vec<PathBuf> {
        let entries = self.active_entries();
        self.order
            .iter()
            .filter_map(|&index| {
                let path = &entries.get(index)?.path;
                self.selected.contains(path).then(|| path.clone())
            })
            .collect()
    }

    pub(crate) fn selected_entry(&self) -> Option<&EntryInfo> {
        let anchor = self
            .anchor
            .as_ref()
            .filter(|anchor| self.selected.contains(*anchor))?;
        self.active_entries()
            .iter()
            .find(|entry| &entry.path == anchor)
    }

    pub(crate) fn single_selection_path(&self) -> Option<PathBuf> {
        if self.selected.len() != 1 {
            return None;
        }
        self.anchor
            .as_ref()
            .filter(|anchor| self.selected.contains(*anchor))
            .cloned()
    }

    /// Selecciona el primer elemento que empieza por el texto tecleado. Si se
    /// repite la misma letra, avanza al siguiente elemento con esa inicial.
    pub(crate) fn type_ahead(&mut self, text: &str) -> bool {
        let now = Instant::now();
        let expired = self
            .type_ahead_at
            .is_none_or(|last| now.duration_since(last) > TYPE_AHEAD_TIMEOUT);
        if expired {
            self.type_ahead.clear();
        }
        self.type_ahead.push_str(&text.to_lowercase());
        self.type_ahead_at = Some(now);

        if self.type_ahead.is_empty() || self.visible.is_empty() {
            return false;
        }

        let chars: Vec<char> = self.type_ahead.chars().collect();
        let repeated = chars.len() > 1 && chars.windows(2).all(|pair| pair[0] == pair[1]);
        let prefix = if repeated {
            chars[0].to_string()
        } else {
            self.type_ahead.clone()
        };

        let entries = if self.search.active {
            &self.search.results
        } else {
            &self.entries
        };
        let current_position = self.anchor.as_ref().and_then(|anchor| {
            self.visible.iter().position(|&index| {
                entries
                    .get(index)
                    .is_some_and(|entry| &entry.path == anchor)
            })
        });
        let matches: Vec<(usize, PathBuf)> = self
            .visible
            .iter()
            .enumerate()
            .filter_map(|(position, &index)| {
                let entry = entries.get(index)?;
                entry
                    .name_lower
                    .starts_with(&prefix)
                    .then(|| (position, entry.path.clone()))
            })
            .collect();
        if matches.is_empty() {
            return false;
        }

        let chosen = if repeated {
            current_position
                .and_then(|current| {
                    matches
                        .iter()
                        .find(|(position, _)| *position > current)
                        .or_else(|| matches.first())
                })
                .unwrap_or(&matches[0])
        } else {
            &matches[0]
        };

        self.selected.clear();
        self.selected.insert(chosen.1.clone());
        self.anchor = Some(chosen.1.clone());
        self.scroll_to_selected = true;
        true
    }
}

fn compare_entries(
    left: &EntryInfo,
    right: &EntryInfo,
    column: SortColumn,
    ascending: bool,
    folders_first: bool,
) -> Ordering {
    // Al ordenar por fecha se mezclan carpetas y archivos; en el resto de
    // columnas las carpetas aparecen primero si el ajuste está activo.
    let by_date = matches!(column, SortColumn::Modified | SortColumn::Created);
    let folders = if by_date || !folders_first {
        Ordering::Equal
    } else {
        right.is_dir.cmp(&left.is_dir)
    };
    if folders != Ordering::Equal {
        return folders;
    }

    let ordering = match column {
        SortColumn::Name => left.name_lower.cmp(&right.name_lower),
        SortColumn::Size => left.size.cmp(&right.size),
        SortColumn::Modified => compare_modified(left.modified, right.modified),
        SortColumn::Created => compare_modified(left.created, right.created),
        SortColumn::Kind => entry_kind_key(left).cmp(&entry_kind_key(right)),
    }
    .then_with(|| left.name_lower.cmp(&right.name_lower));

    if ascending {
        ordering
    } else {
        ordering.reverse()
    }
}

fn compare_modified(left: Option<SystemTime>, right: Option<SystemTime>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn entry_kind_key(entry: &EntryInfo) -> String {
    if entry.is_dir {
        return "carpeta".to_owned();
    }

    entry
        .path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> EntryInfo {
        EntryInfo {
            name: name.to_owned(),
            name_lower: name.to_lowercase(),
            path: PathBuf::from(format!(r"C:\root\{name}")),
            is_dir: false,
            size: 0,
            created: None,
            modified: None,
            relative_location: None,
        }
    }

    fn dated_entry(name: &str, is_dir: bool, seconds: u64) -> EntryInfo {
        let mut entry = entry(name);
        entry.is_dir = is_dir;
        entry.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        entry.created = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        entry
    }

    #[test]
    fn date_sort_mixes_folders_and_files_but_name_keeps_folders_first() {
        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.set_entries(vec![
            dated_entry("carpeta_vieja", true, 10),
            dated_entry("archivo_nuevo.txt", false, 30),
            dated_entry("carpeta_nueva", true, 20),
            dated_entry("archivo_viejo.txt", false, 5),
        ]);

        tab.sort_column = SortColumn::Modified;
        tab.sort_ascending = true;
        tab.rebuild_order();
        tab.rebuild_visible();
        let names: Vec<&str> = tab
            .visible
            .iter()
            .filter_map(|&index| tab.entries.get(index).map(|entry| entry.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                "archivo_viejo.txt",
                "carpeta_vieja",
                "carpeta_nueva",
                "archivo_nuevo.txt"
            ]
        );

        tab.sort_column = SortColumn::Name;
        tab.sort_ascending = true;
        tab.rebuild_order();
        tab.rebuild_visible();
        let names: Vec<&str> = tab
            .visible
            .iter()
            .filter_map(|&index| tab.entries.get(index).map(|entry| entry.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                "carpeta_nueva",
                "carpeta_vieja",
                "archivo_nuevo.txt",
                "archivo_viejo.txt"
            ]
        );
    }

    #[test]
    fn type_ahead_cycles_repeated_letters() {
        let mut tab = Tab::new(1, PathBuf::from(r"C:\root"));
        tab.set_entries(vec![
            entry("alpha.txt"),
            entry("bravo.txt"),
            entry("bueno.txt"),
            entry("otro.txt"),
        ]);

        assert!(tab.type_ahead("b"));
        assert_eq!(
            tab.selected.iter().next().map(|path| path.file_name()),
            Some(Some(std::ffi::OsStr::new("bravo.txt")))
        );

        assert!(tab.type_ahead("b"));
        assert_eq!(
            tab.selected.iter().next().map(|path| path.file_name()),
            Some(Some(std::ffi::OsStr::new("bueno.txt")))
        );

        assert!(tab.type_ahead("b"));
        assert_eq!(
            tab.selected.iter().next().map(|path| path.file_name()),
            Some(Some(std::ffi::OsStr::new("bravo.txt")))
        );

        tab.type_ahead.clear();
        tab.type_ahead_at = None;
        assert!(tab.type_ahead("ot"));
        assert_eq!(
            tab.selected.iter().next().map(|path| path.file_name()),
            Some(Some(std::ffi::OsStr::new("otro.txt")))
        );
    }
}
