//! Paleta rápida tipo Spotlight (`Ctrl+K`) con búsqueda difusa sin acentos ni
//! mayúsculas, 100 % en memoria (0 I/O y 0 % CPU en reposo).

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteCategory {
    Tab,
    Drive,
    QuickAccess,
    Recent,
    Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    SwitchTab(usize),
    Navigate(PathBuf),
    OpenRecycleBin,
    NewFolder,
    ToggleSplit,
    TogglePreview,
    ToggleHidden,
    OpenTerminalHere,
    ConnectNetwork,
    EmptyTrash,
    OpenSettings,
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
}

impl PaletteEntry {
    pub(crate) fn new(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        shortcut: &'static str,
        category: PaletteCategory,
        action: PaletteAction,
    ) -> Self {
        let title = title.into();
        let subtitle = subtitle.into();
        let search_title = fold_diacritics_lower(&title);
        let search_subtitle = fold_diacritics_lower(&subtitle);
        Self {
            title,
            subtitle,
            shortcut,
            category,
            action,
            search_title,
            search_subtitle,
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
            let sub_score = match_token(&entry.search_subtitle, token).map(|s| s - 35);
            match (title_score, sub_score) {
                (Some(a), Some(b)) => total_score += a.max(b),
                (Some(a), None) => total_score += a,
                (None, Some(b)) => total_score += b,
                (None, None) => {
                    matched_all = false;
                    break;
                }
            }
        }

        if matched_all {
            let category_bonus = match entry.category {
                PaletteCategory::Tab => 12,
                PaletteCategory::QuickAccess => 8,
                PaletteCategory::Drive => 6,
                PaletteCategory::Recent => 4,
                PaletteCategory::Action => 10,
            };
            scored.push((total_score + category_bonus, idx));
        }
    }

    scored.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    scored.into_iter().map(|(_, idx)| idx).collect()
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
            PaletteEntry::new(
                "Nueva carpeta",
                "Acción",
                "Ctrl+Shift+N",
                PaletteCategory::Action,
                PaletteAction::NewFolder,
            ),
            PaletteEntry::new(
                "Abrir en Terminal aquí",
                "Acción",
                "",
                PaletteCategory::Action,
                PaletteAction::OpenTerminalHere,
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

        let hits = filter_and_rank(&entries, "TERMINAL");
        assert_eq!(hits.first().copied(), Some(2));
    }

    #[test]
    fn ranks_prefix_above_fuzzy_and_supports_fuzzy_subsequence() {
        let entries = sample_entries();
        let hits = filter_and_rank(&entries, "nvcrp");
        assert_eq!(hits.first().copied(), Some(1));

        let hits = filter_and_rank(&entries, "doc");
        assert_eq!(hits.first().copied(), Some(3));
    }
}
