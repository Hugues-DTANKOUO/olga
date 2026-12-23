//! Text search across the rendered plain-text view.
//!
//! Search runs against the cached `text_by_page` output — the same content
//! [`crate::api::Document::text`] and [`crate::api::Page::text`] return. A
//! query is matched as a case-insensitive **substring** using Unicode
//! lowercase mappings, so "société" finds "SOCIÉTÉ". Accents are significant.
//!
//! Each [`SearchHit`] carries the page, line number, character offset, the
//! matched substring and its full line for context. Both page and line are
//! **1-based** to match the rest of the public API. Character offsets
//! (`col_start`) are 0-based Unicode-scalar positions within the line.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A single match returned by [`crate::api::Document::search`] or
/// [`crate::api::Page::search`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// 1-based page number.
    pub page: u32,
    /// 1-based line number within the page's rendered text.
    pub line: u32,
    /// 0-based character column where the match starts.
    pub col_start: u32,
    /// The substring that matched — preserves original casing.
    pub match_text: String,
    /// The full line the match was found on, for UI context / snippets.
    pub snippet: String,
}

/// Search every page in `text_by_page` for `query` (case-insensitive).
///
/// Empty queries yield an empty hit list — otherwise every single character
/// on every page would match.
pub(crate) fn search_all(text_by_page: &BTreeMap<usize, String>, query: &str) -> Vec<SearchHit> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let mut out = Vec::new();
    for (page, text) in text_by_page {
        search_page(*page as u32, text, &needle, &mut out);
    }
    out
}

/// Search a single page's text. `page` is already 1-based on the public API.
pub(crate) fn search_one_page(page: u32, text: &str, query: &str) -> Vec<SearchHit> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let mut out = Vec::new();
    search_page(page, text, &needle, &mut out);
    out
}

fn search_page(page: u32, text: &str, needle: &str, out: &mut Vec<SearchHit>) {
    let Some(first) = needle.chars().next() else {
        return;
    };
    for (line_idx, line) in text.lines().enumerate() {
        let folded = FoldedLine::new(line);
        let mut from = 0;
        let mut counted = 0;
        let mut col_start = 0u32;
        while let Some(found) = folded.text[from..].find(needle) {
            let start = from + found;
            // Step over one character only, so overlapping matches are kept.
            from = start + first.len_utf8();
            let Some(span) = folded.original_span(start, start + needle.len()) else {
                continue;
            };
            col_start += line[counted..span.start].chars().count() as u32;
            counted = span.start;
            out.push(SearchHit {
                page,
                line: (line_idx as u32).saturating_add(1),
                col_start,
                match_text: line[span].to_string(),
                snippet: line.to_string(),
            });
        }
    }
}

/// A lowercased line that remembers where each of its characters came from:
/// lowercasing can change a character's byte length ("İ", "ẞ").
struct FoldedLine {
    text: String,
    /// `(folded offset, original offset)` at each original character boundary,
    /// end of line included. Empty for ASCII lines, whose offsets are equal.
    boundaries: Vec<(usize, usize)>,
}

impl FoldedLine {
    fn new(line: &str) -> Self {
        if line.is_ascii() {
            return Self {
                text: line.to_ascii_lowercase(),
                boundaries: Vec::new(),
            };
        }
        let mut text = String::with_capacity(line.len());
        let mut boundaries = Vec::with_capacity(line.len() + 1);
        for (offset, ch) in line.char_indices() {
            boundaries.push((text.len(), offset));
            text.extend(ch.to_lowercase());
        }
        boundaries.push((text.len(), line.len()));
        Self { text, boundaries }
    }

    /// Original byte range of a folded match, or `None` when the match starts
    /// or ends inside the expansion of a single original character.
    fn original_span(&self, start: usize, end: usize) -> Option<std::ops::Range<usize>> {
        if self.boundaries.is_empty() {
            return Some(start..end);
        }
        let original = |folded: usize| {
            self.boundaries
                .binary_search_by_key(&folded, |(folded, _)| *folded)
                .ok()
                .map(|index| self.boundaries[index].1)
        };
        Some(original(start)?..original(end)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(text: &str, query: &str) -> Vec<(u32, u32, String)> {
        search_one_page(1, text, query)
            .into_iter()
            .map(|hit| (hit.line, hit.col_start, hit.match_text))
            .collect()
    }

    #[test]
    fn a_match_starting_with_a_multibyte_character_does_not_panic() {
        assert_eq!(
            hits("été, été", "été"),
            [(1, 0, "été".into()), (1, 5, "été".into())]
        );
    }

    #[test]
    fn case_is_ignored_beyond_ascii() {
        assert_eq!(
            hits("Une\nLa SOCIÉTÉ de l'Île", "société"),
            [(2, 3, "SOCIÉTÉ".into())]
        );
        assert_eq!(hits("L'Île", "île"), [(1, 2, "Île".into())]);
    }

    #[test]
    fn offsets_survive_characters_whose_lowercase_is_longer() {
        assert_eq!(hits("İİ été", "ÉTÉ"), [(1, 3, "été".into())]);
    }

    #[test]
    fn overlapping_matches_are_kept() {
        assert_eq!(hits("aaa", "aa").len(), 2);
        assert_eq!(hits("ééé", "éé").len(), 2);
    }
}
