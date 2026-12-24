//! Paleta rápida tipo Spotlight (`Ctrl+K`) con búsqueda difusa sin acentos ni
//! mayúsculas, 100 % en memoria (0 I/O y 0 % CPU en reposo).

use std::path::PathBuf;

use crate::config::{ThemeMode, ViewMode};
use crate::integrations::{IntegrationAction, TerminalShell};
use crate::state::tab::SortColumn;
use crate::ui::modals::SettingsSection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteCategory {
    Tab,
    Drive,
    QuickAccess,
    Recent,
    Action,
    Option,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    SwitchTab(usize),
    Navigate(PathBuf),
    OpenFile(PathBuf),
    OpenRecycleBin,
    SetTheme(ThemeMode),
    SetViewMode(ViewMode),
    SetShowHidden(bool),
    SetShowExtensions(bool),
    SetPersistRecent(bool),
    SetPersistRecentNetwork(bool),
    SetUseWindowsTerminal(bool),
    TogglePreview,
    NewTab,
    NewWindow,
    OpenTerminal(TerminalShell),
    ConnectNetwork,
    Undo,
    Redo,
    Reload,
    ReloadConfig,
    OpenConfigToml,
    ClearRecent,
    ResetColumnWidths,
    NewTextFile,
    NewFolder,
    SortBy(SortColumn),
    OpenSettings(Option<SettingsSection>),
    CheckUpdates,
    EmptyTrash,
    // Acciones contextuales sobre selección o carpeta actual.
    OpenInNewTab(PathBuf),
    OpenInNewWindow(PathBuf),
    TogglePin(PathBuf),
    CopyPath(Vec<PathBuf>),
    CopyName(Vec<PathBuf>),
    CopyUnixPath(Vec<PathBuf>),
    OpenProperties(Vec<PathBuf>),
    OpenInExplorer { path: PathBuf, select: bool },
    ComputeSha256(PathBuf),
    RunIntegration(IntegrationAction),
}

#[derive(Clone, Debug)]
pub(crate) struct PaletteEntry {
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) shortcut: &'static str,
    pub(crate) category: PaletteCategory,
    pub(crate) action: PaletteAction,
    search_title: String,
    search_subtitle: String,
    search_keywords: String,
}

impl PaletteEntry {
    pub(crate) fn new(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        shortcut: &'static str,
        category: PaletteCategory,
        action: PaletteAction,
    ) -> Self {
        Self::with_keywords(title, subtitle, "", shortcut, category, action)
    }

    pub(crate) fn with_keywords(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        keywords: &str,
        shortcut: &'static str,
        category: PaletteCategory,
        action: PaletteAction,
    ) -> Self {
        let title = title.into();
        let subtitle = subtitle.into();
        let search_title = fold_diacritics_lower(&title);
        let search_subtitle = fold_diacritics_lower(&subtitle);
        let search_keywords = fold_diacritics_lower(keywords);
        Self {
            title,
            subtitle,
            shortcut,
            category,
            action,
            search_title,
            search_subtitle,
            search_keywords,
        }
    }
}

/// Filtra y ordena los índices de `entries` según la consulta `query`.
pub(crate) fn filter_and_rank(entries: &[PaletteEntry], query: &str) -> Vec<usize> {
    let needle = fold_diacritics_lower(query.trim());
    if needle.is_empty() {
        return (0..entries.len()).collect();
    }

    let tokens: Vec<&str> = needle.split_whitespace().collect();
    let mut scored: Vec<(i32, usize)> = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        let mut total_score = 0i32;
        let mut matched_all = true;

        for token in &tokens {
            let title_score = match_token(&entry.search_title, token);
            let kw_score = if entry.search_keywords.is_empty() {
                None
            } else {
                match_token(&entry.search_keywords, token).map(|s| s - 15)
            };
            let sub_score = if entry.search_subtitle.is_empty() {
                None
            } else {
                match_token(&entry.search_subtitle, token).map(|s| s - 35)
            };
            let best = [title_score, kw_score, sub_score]
                .into_iter()
                .flatten()
                .max();
            match best {
                Some(score) => total_score += score,
                None => {
                    matched_all = false;
                    break;
                }
            }
        }

        if matched_all {
            let category_bonus = match entry.category {
                PaletteCategory::Tab => 12,
                PaletteCategory::Option => 11,
                PaletteCategory::Action => 10,
                PaletteCategory::QuickAccess => 8,
                PaletteCategory::Drive => 6,
                PaletteCategory::Recent => 4,
            };
            let terminal_bonus = terminal_query_bonus(&needle, &entry.action);
            scored.push((total_score + category_bonus + terminal_bonus, idx));
        }
    }

    scored.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    scored.into_iter().map(|(_, idx)| idx).collect()
}

/// Prioriza los 4 comandos de terminal según prefijos naturales (`cm`/`cmd`, `power`/`powe`/`ps`, `terminal`).
fn terminal_query_bonus(needle: &str, action: &PaletteAction) -> i32 {
    let PaletteAction::OpenTerminal(shell) = action else {
        return 0;
    };

    if needle == "cm" || needle == "cmd" || needle.starts_with("cmd ") {
        return match shell {
            TerminalShell::Cmd => 260,
            TerminalShell::CmdAdmin => 250,
            TerminalShell::PowerShell | TerminalShell::PowerShellAdmin => -60,
        };
    }

    if needle == "ps"
        || needle == "powe"
        || needle == "power"
        || needle.starts_with("powershell")
    {
        return match shell {
            TerminalShell::PowerShell => 260,
            TerminalShell::PowerShellAdmin => 250,
            TerminalShell::Cmd | TerminalShell::CmdAdmin => -60,
        };
    }

    if needle == "terminal" || needle.starts_with("term") {
        return match shell {
            TerminalShell::PowerShell => 260,
            TerminalShell::PowerShellAdmin => 250,
            TerminalShell::Cmd => 180,
            TerminalShell::CmdAdmin => 170,
        };
    }

    0
}

fn match_token(haystack: &str, needle: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack == needle {
        return Some(300);
    }
    if haystack.starts_with(needle) {
        return Some(240 - (haystack.len().saturating_sub(needle.len())).min(60) as i32);
    }
    if let Some(pos) = haystack.find(needle) {
        let boundary = pos == 0
            || haystack[..pos]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_alphanumeric());
        let bonus = if boundary { 180 } else { 130 };
        return Some(bonus - (pos.min(50) as i32));
    }

    // Coincidencia difusa (subsecuencia ordenada de caracteres).
    let mut hay_chars = haystack.char_indices().peekable();
    let mut score = 70i32;
    let mut prev_pos: Option<usize> = None;
    let mut prev_boundary = true;

    for target in needle.chars() {
        let mut found = None;
        for (idx, ch) in hay_chars.by_ref() {
            if ch == target {
                found = Some((idx, prev_boundary));
                prev_boundary = !ch.is_alphanumeric();
                break;
            }
            prev_boundary = !ch.is_alphanumeric();
        }
        let (pos, at_boundary) = found?;
        if at_boundary {
            score += 12;
        }
        if let Some(prev) = prev_pos {
            let gap = pos.saturating_sub(prev + 1);
            if gap == 0 {
                score += 8;
            } else {
                score -= (gap.min(12) as i32) * 2;
            }
        }
        prev_pos = Some(pos);
    }

    Some(score.max(1))
}

/// Normaliza a minúsculas eliminando acentos y diacríticos comunes.
pub(crate) fn fold_diacritics_lower(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars().flat_map(char::to_lowercase) {
        let folded = match ch {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            'ý' | 'ÿ' => 'y',
            other => other,
        };
        out.push(folded);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<PaletteEntry> {
        vec![
            PaletteEntry::new(
                "Imágenes",
                r"C:\Users\Demo\Pictures",
                "",
                PaletteCategory::QuickAccess,
                PaletteAction::Navigate(PathBuf::from(r"C:\Users\Demo\Pictures")),
            ),
            PaletteEntry::with_keywords(
                "Cambiar a tema Oscuro",
                "Apariencia",
                "theme dark mode oscuro apariencia",
                "",
                PaletteCategory::Option,
                PaletteAction::SetTheme(ThemeMode::Dark),
            ),
            PaletteEntry::with_keywords(
                "Vista de iconos / cuadrícula",
                "Vista",
                "view grid icons cuadricula miniaturas",
                "",
                PaletteCategory::Option,
                PaletteAction::SetViewMode(ViewMode::LargeIcons),
            ),
            PaletteEntry::with_keywords(
                "Ordenar por Tamaño",
                "Ordenación",
                "sort size tamano",
                "",
                PaletteCategory::Action,
                PaletteAction::SortBy(SortColumn::Size),
            ),
            PaletteEntry::new(
                "Documentos (D:)",
                r"D:\",
                "",
                PaletteCategory::Drive,
                PaletteAction::Navigate(PathBuf::from(r"D:\")),
            ),
        ]
    }

    #[test]
    fn matches_case_and_accent_insensitively() {
        let entries = sample_entries();
        let hits = filter_and_rank(&entries, "imagenes");
        assert_eq!(hits.first().copied(), Some(0));

        let hits = filter_and_rank(&entries, "TAMANO");
        assert_eq!(hits.first().copied(), Some(3));
    }

    #[test]
    fn finds_app_options_by_title_and_keywords() {
        let entries = sample_entries();
        let hits = filter_and_rank(&entries, "tema oscuro");
        assert_eq!(hits.first().copied(), Some(1));

        let hits = filter_and_rank(&entries, "cuadricula");
        assert_eq!(hits.first().copied(), Some(2));

        let hits = filter_and_rank(&entries, "vista");
        assert_eq!(hits.first().copied(), Some(2));
    }

    #[test]
    fn ranks_four_terminal_commands_for_cmd_power_and_terminal_queries() {
        let entries = vec![
            PaletteEntry::with_keywords(
                "Abrir en CMD",
                "Sobre: carpeta actual",
                "cmd terminal consola shell prompt",
                "",
                PaletteCategory::Action,
                PaletteAction::OpenTerminal(TerminalShell::Cmd),
            ),
            PaletteEntry::with_keywords(
                "Abrir en CMD (Administrador)",
                "Sobre: carpeta actual",
                "cmd admin administrador terminal consola shell",
                "",
                PaletteCategory::Action,
                PaletteAction::OpenTerminal(TerminalShell::CmdAdmin),
            ),
            PaletteEntry::with_keywords(
                "Abrir en PowerShell",
                "Sobre: carpeta actual",
                "powershell ps terminal consola shell",
                "",
                PaletteCategory::Action,
                PaletteAction::OpenTerminal(TerminalShell::PowerShell),
            ),
            PaletteEntry::with_keywords(
                "Abrir en PowerShell (Administrador)",
                "Sobre: carpeta actual",
                "powershell ps admin administrador terminal consola shell",
                "",
                PaletteCategory::Action,
                PaletteAction::OpenTerminal(TerminalShell::PowerShellAdmin),
            ),
        ];

        for q in ["cm", "cmd"] {
            let hits = filter_and_rank(&entries, q);
            assert_eq!(&hits[..2], &[0, 1], "query {q:?} debe priorizar CMD");
        }

        for q in ["power", "powe", "ps"] {
            let hits = filter_and_rank(&entries, q);
            assert_eq!(&hits[..2], &[2, 3], "query {q:?} debe priorizar PowerShell");
        }

        let hits = filter_and_rank(&entries, "terminal");
        assert_eq!(hits, vec![2, 3, 0, 1]);
    }
}
