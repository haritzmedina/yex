//! Estado y lógica no visual de las pestañas.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Modifiers};
use globset::GlobMatcher;
use trash::TrashItem;

use crate::archive::{self, ArchiveEntry, ArchiveIndex};
use crate::config::{ColumnSettings, ColumnWidths, ViewMode};
use crate::fs_ops::EntryInfo;
use crate::i18n::Lang;
use crate::integrations::{AvailableIntegrations, IntegrationAction};
use crate::search;
use crate::trash_bin::{TrashEntry, TrashSize};
use crate::util::same_path;

const TYPE_AHEAD_TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TabLocation {
    Path(PathBuf),
    RecycleBin,
    Archive {
        archive_path: PathBuf,
        inner_path: String,
    },
}

impl TabLocation {
    pub(crate) fn is_recycle_bin(&self) -> bool {
        matches!(self, Self::RecycleBin)
    }

    pub(crate) fn is_archive(&self) -> bool {
        matches!(self, Self::Archive { .. })
    }

    pub(crate) fn as_path(&self) -> Option<&Path> {
        match self {
            Self::Path(path) => Some(path.as_path()),
            Self::RecycleBin | Self::Archive { .. } => None,
        }
    }

    pub(crate) fn display_input(&self) -> String {
        match self {
            Self::Path(path) => path.display().to_string(),
            Self::RecycleBin => String::new(),
            Self::Archive {
                archive_path,
                inner_path,
            } => {
                if inner_path.is_empty() {
                    archive_path.display().to_string()
                } else {
                    format!(
                        "{}\\{}",
                        archive_path.display(),
                        inner_path.replace('/', "\\")
                    )
                }
            }
        }
    }

    pub(crate) fn same_location(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::RecycleBin, Self::RecycleBin) => true,
            (Self::Path(left), Self::Path(right)) => same_path(left, right),
            (
                Self::Archive {
                    archive_path: left_arch,
                    inner_path: left_inner,
                },
                Self::Archive {
                    archive_path: right_arch,
                    inner_path: right_inner,
                },
            ) => same_path(left_arch, right_arch) && left_inner == right_inner,
            _ => false,
        }
    }
}

#[derive(Debug)]
pub(crate) enum ArchiveAction {
    EnterDir(String),
    OpenFile(String),
    CopyEntries(Vec<String>),
    ExtractSelected(Vec<String>),
    ExtractAll,
}

#[derive(Debug)]
pub(crate) enum TrashAction {
    Restore(Vec<TrashItem>),
    ConfirmPurge(Vec<TrashItem>),
    ConfirmEmpty,
    CopyOriginalLocations(Vec<PathBuf>),
    Refresh,
}

#[derive(Debug)]
pub(crate) enum TabAction {
    Open {
        path: PathBuf,
        is_dir: bool,
    },
    Retry,
    Context(ContextAction),
    Trash(TrashAction),
    Archive(ArchiveAction),
    SetColumns(ColumnSettings),
    SetColumnWidths(ColumnWidths),
    ResetColumnWidths,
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
    OpenInExplorer(PathBuf),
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
    OpenNewWindow {
        path: PathBuf,
    },
    TogglePin(PathBuf),
    Properties(Vec<PathBuf>),
    Refresh,
}

pub(crate) struct TabUiOptions<'a> {
    pub(crate) has_clipboard: bool,
    pub(crate) hide_known_extensions: bool,
    pub(crate) view_mode: ViewMode,
    pub(crate) columns: &'a ColumnSettings,
    pub(crate) column_widths: ColumnWidths,
    pub(crate) pinned: &'a HashSet<String>,
    pub(crate) integrations: &'a AvailableIntegrations,
    pub(crate) lang: Lang,
    pub(crate) trash_busy: bool,
    pub(crate) archive_busy: bool,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SortColumn {
    Name,
    Size,
    Modified,
    Created,
    Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrashSortColumn {
    Name,
    OriginalLocation,
    Deleted,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveSortColumn {
    Name,
    Size,
    CompressedSize,
    Modified,
}

pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) location: TabLocation,
    pub(crate) path_input: String,
    pub(crate) entries: Vec<EntryInfo>,
    pub(crate) trash_entries: Vec<TrashEntry>,
    pub(crate) archive_index: Option<Arc<ArchiveIndex>>,
    pub(crate) archive_entries: Vec<ArchiveEntry>,
    pub(crate) order: Vec<usize>,
    pub(crate) visible: Vec<usize>,
    pub(crate) filter: String,
    pub(crate) filter_lower: String,
    pub(crate) filter_glob: Option<GlobMatcher>,
    pub(crate) sort_column: SortColumn,
    pub(crate) sort_ascending: bool,
    pub(crate) trash_sort_column: TrashSortColumn,
    pub(crate) trash_sort_ascending: bool,
    pub(crate) archive_sort_column: ArchiveSortColumn,
    pub(crate) archive_sort_ascending: bool,
    pub(crate) folders_first: bool,
    pub(crate) selected: HashSet<PathBuf>,
    pub(crate) anchor: Option<PathBuf>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) history: Vec<TabLocation>,
    pub(crate) history_index: usize,
    pub(crate) pending_request: Option<u64>,
    pub(crate) pending_address_request: Option<u64>,
    pub(crate) pending_preserve_state: bool,
    pub(crate) scroll_to_selected: bool,
    pub(crate) scroll_to_top: bool,
    pub(crate) last_scroll_offset: egui::Vec2,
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
    #[cfg(test)]
    pub(crate) fn new(id: u64, path: PathBuf) -> Self {
        Self::new_location(id, TabLocation::Path(path))
    }

    pub(crate) fn new_location(id: u64, location: TabLocation) -> Self {
        Self {
            id,
            path_input: location.display_input(),
            history: vec![location.clone()],
            location,
            entries: Vec::new(),
            trash_entries: Vec::new(),
            archive_index: None,
            archive_entries: Vec::new(),
            order: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            filter_lower: String::new(),
            filter_glob: None,
            sort_column: SortColumn::Name,
            sort_ascending: true,
            trash_sort_column: TrashSortColumn::Deleted,
            trash_sort_ascending: false,
            archive_sort_column: ArchiveSortColumn::Name,
            archive_sort_ascending: true,
            folders_first: true,
            selected: HashSet::new(),
            anchor: None,
            loading: false,
            error: None,
            history_index: 0,
            pending_request: None,
            pending_address_request: None,
            pending_preserve_state: false,
            scroll_to_selected: false,
            scroll_to_top: false,
            last_scroll_offset: egui::Vec2::ZERO,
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

    pub(crate) fn is_recycle_bin(&self) -> bool {
        self.location.is_recycle_bin()
    }

    pub(crate) fn is_archive(&self) -> bool {
        self.location.is_archive()
    }

    pub(crate) fn archive_location(&self) -> Option<(&Path, &str)> {
        match &self.location {
            TabLocation::Archive {
                archive_path,
                inner_path,
            } => Some((archive_path.as_path(), inner_path.as_str())),
            _ => None,
        }
    }

    pub(crate) fn clear_archive_memory(&mut self) {
        self.archive_index = None;
        self.archive_entries.clear();
        self.archive_entries.shrink_to_fit();
    }

    pub(crate) fn set_archive_index(&mut self, index: Arc<ArchiveIndex>, inner_path: &str) {
        self.archive_entries = archive::list_directory(&index, inner_path);
        self.archive_index = Some(index);
        self.rebuild_order();
        self.rebuild_visible();
        self.prune_selection_to_visible();
    }

    pub(crate) fn refresh_archive_directory(&mut self, inner_path: &str) {
        if let Some(index) = &self.archive_index {
            self.archive_entries = archive::list_directory(index, inner_path);
            self.rebuild_order();
            self.rebuild_visible();
            self.prune_selection_to_visible();
        }
    }

    pub(crate) fn current_dir(&self) -> Option<&Path> {
        self.location.as_path()
    }

    pub(crate) fn title(&self, lang: Lang) -> String {
        let raw = match &self.location {
            TabLocation::Path(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| path.display().to_string()),
            TabLocation::RecycleBin => lang.strings().trash_title.to_owned(),
            TabLocation::Archive {
                archive_path,
                inner_path,
            } => {
                if inner_path.is_empty() {
                    archive_path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| archive_path.display().to_string())
                } else {
                    inner_path
                        .rsplit('/')
                        .next()
                        .unwrap_or(inner_path)
                        .to_owned()
                }
            }
        };

        const MAX_CHARS: usize = 28;
        if raw.chars().count() <= MAX_CHARS {
            raw
        } else {
            let mut title: String = raw.chars().take(MAX_CHARS - 1).collect();
            title.push('…');
            title
        }
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }

    /// Registra una nueva ubicación en el historial si `push_history` está activo.
    pub(crate) fn record_navigation(&mut self, location: &TabLocation, push_history: bool) {
        if self.history.is_empty() {
            self.history.push(location.clone());
            self.history_index = 0;
        } else if push_history && !location.same_location(&self.location) {
            let keep = (self.history_index + 1).min(self.history.len());
            self.history.truncate(keep);
            self.history.push(location.clone());
            self.history_index = self.history.len() - 1;
        }
    }

    pub(crate) fn step_back(&mut self) -> Option<TabLocation> {
        if self.history_index == 0 {
            return None;
        }
        let new_index = self.history_index - 1;
        let location = self.history.get(new_index)?.clone();
        self.history_index = new_index;
        Some(location)
    }

    pub(crate) fn step_forward(&mut self) -> Option<TabLocation> {
        let new_index = self.history_index + 1;
        let location = self.history.get(new_index)?.clone();
        self.history_index = new_index;
        Some(location)
    }

    pub(crate) fn set_entries(&mut self, entries: Vec<EntryInfo>) {
        self.entries = entries;
        self.rebuild_order();
        self.rebuild_visible();
    }

    pub(crate) fn set_trash_entries(&mut self, entries: Vec<TrashEntry>) {
        self.trash_entries = entries;
        self.rebuild_order();
        self.rebuild_visible();
        self.prune_selection_to_visible();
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

    pub(crate) fn item_key_at(&self, index: usize) -> Option<&PathBuf> {
        if self.is_recycle_bin() {
            self.trash_entries.get(index).map(|entry| &entry.id_key)
        } else if self.is_archive() {
            self.archive_entries
                .get(index)
                .map(|entry| &entry.virtual_path)
        } else {
            self.active_entries().get(index).map(|entry| &entry.path)
        }
    }

    fn item_name_lower_at(&self, index: usize) -> Option<&str> {
        if self.is_recycle_bin() {
            self.trash_entries
                .get(index)
                .map(|entry| entry.name_lower.as_str())
        } else if self.is_archive() {
            self.archive_entries
                .get(index)
                .map(|entry| entry.name_lower.as_str())
        } else {
            self.active_entries()
                .get(index)
                .map(|entry| entry.name_lower.as_str())
        }
    }

    pub(crate) fn rebuild_order(&mut self) {
        if self.is_recycle_bin() {
            let column = self.trash_sort_column;
            let ascending = self.trash_sort_ascending;
            let folders_first = self.folders_first;
            let entries = &self.trash_entries;
            let order = &mut self.order;

            order.clear();
            order.extend(0..entries.len());
            order.sort_by(|&left, &right| {
                compare_trash_entries(
                    &entries[left],
                    &entries[right],
                    column,
                    ascending,
                    folders_first,
                )
            });
            return;
        }

        if self.is_archive() {
            let column = self.archive_sort_column;
            let ascending = self.archive_sort_ascending;
            let folders_first = self.folders_first;
            let entries = &self.archive_entries;
            let order = &mut self.order;

            order.clear();
            order.extend(0..entries.len());
            order.sort_by(|&left, &right| {
                compare_archive_entries(
                    &entries[left],
                    &entries[right],
                    column,
                    ascending,
                    folders_first,
                )
            });
            return;
        }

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

        if self.is_recycle_bin() {
            self.visible.reserve(self.order.len());
            if self.filter_lower.is_empty() && self.filter_glob.is_none() {
                self.visible.extend(self.order.iter().copied());
            } else {
                for &index in &self.order {
                    let entry = &self.trash_entries[index];
                    let matches = if let Some(glob) = &self.filter_glob {
                        glob.is_match(&entry.name) || glob.is_match(&entry.original_location)
                    } else {
                        entry.name_lower.contains(&self.filter_lower)
                            || entry.original_location_lower.contains(&self.filter_lower)
                    };
                    if matches {
                        self.visible.push(index);
                    }
                }
            }
            return;
        }

        if self.is_archive() {
            self.visible.reserve(self.order.len());
            if self.filter_lower.is_empty() && self.filter_glob.is_none() {
                self.visible.extend(self.order.iter().copied());
            } else {
                for &index in &self.order {
                    let entry = &self.archive_entries[index];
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
            return;
        }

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
        if !self.is_recycle_bin() && !self.is_archive() && self.search.active {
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

        let visible_paths: HashSet<PathBuf> = self
            .visible
            .iter()
            .filter_map(|&index| self.item_key_at(index).cloned())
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

    pub(crate) fn set_trash_sort(&mut self, column: TrashSortColumn) {
        if self.trash_sort_column == column {
            self.trash_sort_ascending = !self.trash_sort_ascending;
        } else {
            self.trash_sort_column = column;
            self.trash_sort_ascending = !matches!(column, TrashSortColumn::Deleted);
        }

        self.rebuild_order();
        self.rebuild_visible();
    }

    pub(crate) fn set_archive_sort(&mut self, column: ArchiveSortColumn) {
        if self.archive_sort_column == column {
            self.archive_sort_ascending = !self.archive_sort_ascending;
        } else {
            self.archive_sort_column = column;
            self.archive_sort_ascending = true;
        }

        self.rebuild_order();
        self.rebuild_visible();
    }

    pub(crate) fn select_row(&mut self, visible_position: usize, modifiers: Modifiers) {
        let Some(entry_index) = self.visible.get(visible_position).copied() else {
            return;
        };
        let Some(path) = self.item_key_at(entry_index).cloned() else {
            return;
        };

        if modifiers.shift {
            if let Some(anchor) = self.anchor.clone()
                && let Some(anchor_position) = self
                    .visible
                    .iter()
                    .position(|&index| self.item_key_at(index) == Some(&anchor))
            {
                let (start, end) = if anchor_position <= visible_position {
                    (anchor_position, visible_position)
                } else {
                    (visible_position, anchor_position)
                };

                let keys: Vec<PathBuf> = self.visible[start..=end]
                    .iter()
                    .filter_map(|&index| self.item_key_at(index).cloned())
                    .collect();
                self.selected.clear();
                self.selected.extend(keys);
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

    pub(crate) fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    pub(crate) fn activate_row(&mut self, visible_position: usize) -> Option<TabAction> {
        if self.is_recycle_bin() {
            return None;
        }
        let entry_index = *self.visible.get(visible_position)?;
        if self.is_archive() {
            let entry = self.archive_entries.get(entry_index)?;
            let inner = entry.inner_path.clone();
            let vpath = entry.virtual_path.clone();
            let is_dir = entry.is_dir;
            self.selected.clear();
            self.selected.insert(vpath.clone());
            self.anchor = Some(vpath);
            return Some(TabAction::Archive(if is_dir {
                ArchiveAction::EnterDir(inner)
            } else {
                ArchiveAction::OpenFile(inner)
            }));
        }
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

        let current_position = self.anchor.as_ref().and_then(|anchor| {
            self.visible
                .iter()
                .position(|&index| self.item_key_at(index) == Some(anchor))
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
        let Some(path) = self.item_key_at(entry_index).cloned() else {
            return;
        };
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
        let Some(path) = self.item_key_at(entry_index).cloned() else {
            return;
        };
        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path);
        self.scroll_to_selected = true;
    }

    pub(crate) fn select_all_visible(&mut self) {
        if self.visible.is_empty() {
            return;
        }

        let keys: Vec<PathBuf> = self
            .visible
            .iter()
            .filter_map(|&index| self.item_key_at(index).cloned())
            .collect();
        self.selected.clear();
        self.selected.extend(keys.iter().cloned());

        let anchor_is_visible = self
            .anchor
            .as_ref()
            .is_some_and(|anchor| self.selected.contains(anchor));
        if !anchor_is_visible && let Some(first) = keys.first() {
            self.anchor = Some(first.clone());
        }
    }

    pub(crate) fn selected_paths(&self) -> Vec<PathBuf> {
        if self.is_recycle_bin() || self.is_archive() {
            return Vec::new();
        }
        let entries = self.active_entries();
        self.order
            .iter()
            .filter_map(|&index| {
                let path = &entries.get(index)?.path;
                self.selected.contains(path).then(|| path.clone())
            })
            .collect()
    }

    pub(crate) fn selected_archive_inner_paths(&self) -> Vec<String> {
        if !self.is_archive() {
            return Vec::new();
        }
        self.order
            .iter()
            .filter_map(|&index| {
                let entry = self.archive_entries.get(index)?;
                self.selected
                    .contains(&entry.virtual_path)
                    .then(|| entry.inner_path.clone())
            })
            .collect()
    }

    pub(crate) fn single_selected_archive_entry(&self) -> Option<&ArchiveEntry> {
        if !self.is_archive() || self.selected.len() != 1 {
            return None;
        }
        let anchor = self
            .anchor
            .as_ref()
            .filter(|anchor| self.selected.contains(*anchor))?;
        self.archive_entries
            .iter()
            .find(|entry| &entry.virtual_path == anchor)
    }

    pub(crate) fn selected_trash_items(&self) -> Vec<TrashItem> {
        if !self.is_recycle_bin() {
            return Vec::new();
        }
        self.order
            .iter()
            .filter_map(|&index| {
                let entry = self.trash_entries.get(index)?;
                self.selected
                    .contains(&entry.id_key)
                    .then(|| entry.item.clone())
            })
            .collect()
    }

    pub(crate) fn selected_entry(&self) -> Option<&EntryInfo> {
        if self.is_recycle_bin() || self.is_archive() {
            return None;
        }
        let anchor = self
            .anchor
            .as_ref()
            .filter(|anchor| self.selected.contains(*anchor))?;
        self.active_entries()
            .iter()
            .find(|entry| &entry.path == anchor)
    }

    pub(crate) fn single_selection_path(&self) -> Option<PathBuf> {
        if self.is_recycle_bin() || self.is_archive() || self.selected.len() != 1 {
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

        let current_position = self.anchor.as_ref().and_then(|anchor| {
            self.visible
                .iter()
                .position(|&index| self.item_key_at(index) == Some(anchor))
        });
        let matches: Vec<(usize, PathBuf)> = self
            .visible
            .iter()
            .enumerate()
            .filter_map(|(position, &index)| {
                let name_lower = self.item_name_lower_at(index)?;
                let key = self.item_key_at(index)?;
                name_lower
                    .starts_with(&prefix)
                    .then(|| (position, key.clone()))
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

fn compare_archive_entries(
    left: &ArchiveEntry,
    right: &ArchiveEntry,
    column: ArchiveSortColumn,
    ascending: bool,
    folders_first: bool,
) -> Ordering {
    let by_date = matches!(column, ArchiveSortColumn::Modified);
    let folders = if by_date || !folders_first {
        Ordering::Equal
    } else {
        right.is_dir.cmp(&left.is_dir)
    };
    if folders != Ordering::Equal {
        return folders;
    }

    let ordering = match column {
        ArchiveSortColumn::Name => left.name_lower.cmp(&right.name_lower),
        ArchiveSortColumn::Size => left
            .size
            .cmp(&right.size)
            .then_with(|| left.name_lower.cmp(&right.name_lower)),
        ArchiveSortColumn::CompressedSize => left
            .compressed_size
            .cmp(&right.compressed_size)
            .then_with(|| left.name_lower.cmp(&right.name_lower)),
        ArchiveSortColumn::Modified => left
            .modified
            .cmp(&right.modified)
            .then_with(|| left.name_lower.cmp(&right.name_lower)),
    };

    if ascending {
        ordering
    } else {
        ordering.reverse()
    }
}

fn compare_trash_entries(
    left: &TrashEntry,
    right: &TrashEntry,
    column: TrashSortColumn,
    ascending: bool,
    folders_first: bool,
) -> Ordering {
    let by_date = matches!(column, TrashSortColumn::Deleted);
    let folders = if by_date || !folders_first {
        Ordering::Equal
    } else {
        right.is_dir.cmp(&left.is_dir)
    };
    if folders != Ordering::Equal {
        return folders;
    }

    let ordering = match column {
        TrashSortColumn::Name => left.name_lower.cmp(&right.name_lower),
        TrashSortColumn::OriginalLocation => left
            .original_location_lower
            .cmp(&right.original_location_lower)
            .then_with(|| left.name_lower.cmp(&right.name_lower)),
        TrashSortColumn::Deleted => left
            .item
            .time_deleted
            .cmp(&right.item.time_deleted)
            .then_with(|| left.name_lower.cmp(&right.name_lower)),
        TrashSortColumn::Size => compare_trash_size(left.size, right.size)
            .then_with(|| left.name_lower.cmp(&right.name_lower)),
    };

    if ascending {
        ordering
    } else {
        ordering.reverse()
    }
}

fn compare_trash_size(left: TrashSize, right: TrashSize) -> Ordering {
    let key = |size: TrashSize| match size {
        TrashSize::Unknown => (0u8, 0u64),
        TrashSize::Entries(count) => (1u8, count as u64),
        TrashSize::Bytes(bytes) => (2u8, bytes),
    };
    key(left).cmp(&key(right))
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
            is_mpeg_ts: false,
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

    fn trash_entry(
        id: &str,
        name: &str,
        original_parent: &str,
        time_deleted: i64,
        size: TrashSize,
        is_dir: bool,
    ) -> TrashEntry {
        TrashEntry::from_item(
            TrashItem {
                id: std::ffi::OsString::from(id),
                name: std::ffi::OsString::from(name),
                original_parent: PathBuf::from(original_parent),
                time_deleted,
            },
            size,
            is_dir,
        )
    }

    #[test]
    fn recycle_bin_history_navigates_back_and_forward() {
        let docs = TabLocation::Path(PathBuf::from(r"C:\Users\demo\Documents"));
        let downloads = TabLocation::Path(PathBuf::from(r"C:\Users\demo\Downloads"));
        let mut tab = Tab::new_location(1, docs.clone());

        assert!(!tab.can_go_back());
        assert!(!tab.can_go_forward());

        tab.record_navigation(&TabLocation::RecycleBin, true);
        tab.location = TabLocation::RecycleBin;
        assert!(tab.is_recycle_bin());
        assert!(tab.can_go_back());
        assert!(!tab.can_go_forward());
        assert_eq!(tab.title(Lang::Es), "Papelera de reciclaje");
        assert_eq!(tab.title(Lang::En), "Recycle Bin");

        tab.record_navigation(&downloads, true);
        tab.location = downloads.clone();
        assert!(!tab.is_recycle_bin());
        assert_eq!(tab.history.len(), 3);

        let back1 = tab.step_back().expect("back to Recycle Bin");
        assert_eq!(back1, TabLocation::RecycleBin);
        tab.location = back1;
        assert!(tab.can_go_back());
        assert!(tab.can_go_forward());

        let back2 = tab.step_back().expect("back to Documents");
        assert_eq!(back2, docs);
        tab.location = back2;
        assert!(!tab.can_go_back());
        assert!(tab.can_go_forward());

        let fwd1 = tab.step_forward().expect("forward to Recycle Bin");
        assert_eq!(fwd1, TabLocation::RecycleBin);
        tab.location = fwd1;

        let fwd2 = tab.step_forward().expect("forward to Downloads");
        assert_eq!(fwd2, downloads);
        tab.location = fwd2;
        assert!(!tab.can_go_forward());
    }

    #[test]
    fn recycle_bin_filters_by_name_and_original_location() {
        let mut tab = Tab::new_location(1, TabLocation::RecycleBin);
        tab.set_trash_entries(vec![
            trash_entry(
                "id1",
                "factura.pdf",
                r"C:\Users\demo\Documentos\Contabilidad",
                200,
                TrashSize::Bytes(4096),
                false,
            ),
            trash_entry(
                "id2",
                "foto.png",
                r"C:\Users\demo\Imágenes\Vacaciones",
                300,
                TrashSize::Bytes(1024),
                false,
            ),
            trash_entry(
                "id3",
                "borrador.txt",
                r"C:\Users\demo\Escritorio",
                100,
                TrashSize::Bytes(512),
                false,
            ),
        ]);

        // Filtro por subcadena de ubicación original
        tab.filter = "contabilidad".to_owned();
        tab.apply_filter();
        let names: Vec<&str> = tab
            .visible
            .iter()
            .map(|&index| tab.trash_entries[index].name.as_str())
            .collect();
        assert_eq!(names, ["factura.pdf"]);

        // Filtro glob por nombre
        tab.filter = "*.png".to_owned();
        tab.apply_filter();
        let names: Vec<&str> = tab
            .visible
            .iter()
            .map(|&index| tab.trash_entries[index].name.as_str())
            .collect();
        assert_eq!(names, ["foto.png"]);

        // Limpiar filtro recupera todos
        tab.filter.clear();
        tab.apply_filter();
        assert_eq!(tab.visible.len(), 3);
    }

    #[test]
    fn recycle_bin_sorts_by_deleted_name_location_and_size() {
        let mut tab = Tab::new_location(1, TabLocation::RecycleBin);
        tab.set_trash_entries(vec![
            trash_entry(
                "id1",
                "zeta.txt",
                r"C:\Beta",
                100,
                TrashSize::Bytes(300),
                false,
            ),
            trash_entry(
                "id2",
                "alfa.txt",
                r"C:\Gamma",
                300,
                TrashSize::Bytes(100),
                false,
            ),
            trash_entry(
                "id3",
                "carpeta",
                r"C:\Alfa",
                200,
                TrashSize::Entries(5),
                true,
            ),
        ]);

        // Por defecto: fecha de eliminación descendente (más reciente primero), mezclando carpetas y archivos
        fn visible_names(tab: &Tab) -> Vec<&str> {
            tab.visible
                .iter()
                .map(|&index| tab.trash_entries[index].name.as_str())
                .collect()
        }
        assert_eq!(visible_names(&tab), ["alfa.txt", "carpeta", "zeta.txt"]);

        // Ordenar por Nombre ascendente (carpetas primero)
        tab.set_trash_sort(TrashSortColumn::Name);
        assert_eq!(visible_names(&tab), ["carpeta", "alfa.txt", "zeta.txt"]);

        // Invertir orden de Nombre
        tab.set_trash_sort(TrashSortColumn::Name);
        assert_eq!(visible_names(&tab), ["carpeta", "zeta.txt", "alfa.txt"]);

        // Ordenar por Ubicación original ascendente (carpetas primero)
        tab.set_trash_sort(TrashSortColumn::OriginalLocation);
        assert_eq!(visible_names(&tab), ["carpeta", "zeta.txt", "alfa.txt"]);

        // Ordenar por Tamaño ascendente (carpetas primero, luego por bytes)
        tab.set_trash_sort(TrashSortColumn::Size);
        assert_eq!(visible_names(&tab), ["carpeta", "alfa.txt", "zeta.txt"]);

        // Selección múltiple y selected_trash_items
        tab.select_all_visible();
        assert_eq!(tab.selected_trash_items().len(), 3);
        tab.select_row(1, Modifiers::NONE);
        assert_eq!(tab.selected_trash_items().len(), 1);
        tab.select_row(2, Modifiers::CTRL);
        assert_eq!(tab.selected_trash_items().len(), 2);
    }
}
