//! Words and ruling lines onto a grid of characters.

use std::collections::HashMap;
use std::sync::Arc;

use crate::formats::pdf::bidi::to_reading_order;
use crate::output::col_resolve::resolve_cols;
use crate::output::row_cluster::snap_same_row;
use crate::output::rules::{
    GridRule, PdfSegment, adjust_rules, normalize_segments, pdf_segments_bounds, snap_to_grid,
};

use super::words::{Word, merge_adjacent_words};

const MIN_ROWS: usize = 2;
/// Rows beyond this are only added when the text needs them.
const COMFORTABLE_ROWS: usize = 500;
const MAX_ROWS: usize = 20_000;

/// One line of the grid that holds something.
#[derive(Default)]
pub(crate) struct Row {
    pub(crate) cells: Vec<char>,
    /// Emphasised or linked stretches, in the order their words were placed.
    pub(crate) runs: Vec<Run>,
}

#[derive(Clone)]
pub(crate) struct Run {
    pub(crate) start: usize,
    /// First column after the run.
    pub(crate) end: usize,
    pub(crate) is_bold: bool,
    pub(crate) is_italic: bool,
    pub(crate) link: Option<Arc<str>>,
}

impl Row {
    fn fill(&mut self, start: usize, chars: impl IntoIterator<Item = char>) {
        if self.cells.len() < start {
            self.cells.resize(start, ' ');
        }
        for (cell, ch) in (start..).zip(chars) {
            match self.cells.get_mut(cell) {
                Some(cell) => *cell = ch,
                None => self.cells.push(ch),
            }
        }
    }
}

/// Lay out the words of a block, given in page coordinates with y pointing up.
pub(super) fn lay_out(
    mut words: Vec<Word>,
    rules: &[PdfSegment],
    target_cols_override: usize,
) -> Vec<Row> {
    if words.is_empty() {
        return Vec::new();
    }
    // Words and rules must share one coordinate frame: a rule that extends
    // beyond the text would otherwise be clipped away.
    let mut min_x = words.iter().map(|w| w.x).fold(f32::MAX, f32::min);
    let mut max_x = words.iter().map(|w| w.x + w.w).fold(f32::MIN, f32::max);
    let mut min_y = words.iter().map(|w| w.y).fold(f32::MAX, f32::min);
    let mut max_y = words.iter().map(|w| w.y + w.h).fold(f32::MIN, f32::max);
    if let Some((rule_min_x, rule_min_y, rule_max_x, rule_max_y)) = pdf_segments_bounds(rules) {
        min_x = min_x.min(rule_min_x);
        min_y = min_y.min(rule_min_y);
        max_x = max_x.max(rule_max_x);
        max_y = max_y.max(rule_max_y);
    }
    let width = (max_x - min_x).max(1.0);
    let height = (max_y - min_y).max(1.0);
    let rules = normalize_segments(rules, min_x, min_y, width, height);
    let line_height = median(words.iter().map(|word| word.h)) / height;
    for word in &mut words {
        word.normalize(min_x, min_y, width, height);
    }

    // The grid width comes from the unmerged words: the spaces a merge adds
    // would inflate the characters-per-width ratios it is measured from.
    let target_cols = match target_cols_override {
        0 => target_cols(&words),
        cols => cols,
    };
    let words = merge_adjacent_words(words, target_cols);

    // Characters are about twice as tall as wide, so one row stands for the
    // height of two columns.
    let deepest_word = words.iter().map(|word| word.y).fold(0.0f32, f32::max);
    let deepest_rule = rules.iter().map(|r| r.y0.max(r.y1)).fold(0.0f32, f32::max);
    let depth = deepest_word.max(deepest_rule).max(0.1) + 0.05;
    let calibrated = (depth * target_cols as f32 * (height / width).max(1e-3) * 0.5).round();
    let one_per_line = (depth / line_height.max(f32::MIN_POSITIVE)).ceil();
    let ceiling = (one_per_line as usize).clamp(COMFORTABLE_ROWS, MAX_ROWS);
    let row_count = (calibrated as usize).clamp(MIN_ROWS, ceiling);

    // Linear map `[0, 1] → [0, last_row]`: y=1.0 lands exactly on the last
    // row instead of being clamped onto it with the row above.
    let last_row = row_count - 1;
    let positions: Vec<f32> = words.iter().map(|word| word.y * last_row as f32).collect();
    // Words of one baseline must not round to two rows.
    let positions = snap_same_row(&positions);
    let rows: Vec<usize> = positions
        .iter()
        .map(|position| (position.round() as usize).min(last_row))
        .collect();

    // A horizontal rule never shares a row with a word. The lowest position
    // on a row decides on which side of the text the rule goes.
    let mut lowest_position: HashMap<usize, f32> = HashMap::new();
    for (&row, &position) in rows.iter().zip(&positions) {
        let lowest = lowest_position.entry(row).or_insert(position);
        *lowest = lowest.max(position);
    }

    let mut grid: Vec<Row> = std::iter::repeat_with(Row::default)
        .take(row_count)
        .collect();
    // Rules first, so that text wins where they cross.
    let snapped = snap_to_grid(&rules, target_cols, row_count);
    for rule in adjust_rules(snapped, &lowest_position, row_count) {
        draw_rule(&mut grid, rule);
    }

    let last_col = target_cols.saturating_sub(1);
    let scale = (last_col as f32).max(1.0);
    let wanted: Vec<usize> = words
        .iter()
        .map(|word| ((word.x * scale).round() as usize).min(last_col))
        .collect();
    let lengths: Vec<usize> = words.iter().map(|word| word.text.chars().count()).collect();
    let cols = resolve_cols(&rows, &wanted, &lengths);

    for (index, mut word) in words.into_iter().enumerate() {
        let row = &mut grid[rows[index]];
        let start = cols[index];
        to_reading_order(&mut word.text);
        row.fill(start, word.text.chars());
        if word.is_bold || word.is_italic || word.link.is_some() {
            row.runs.push(Run {
                start,
                end: start + lengths[index],
                is_bold: word.is_bold,
                is_italic: word.is_italic,
                link: word.link,
            });
        }
    }

    grid.retain_mut(|row| {
        let end = row.cells.iter().rposition(|cell| !cell.is_whitespace());
        row.cells.truncate(end.map_or(0, |last| last + 1));
        !row.cells.is_empty()
    });
    grid
}

fn draw_rule(grid: &mut [Row], rule: GridRule) {
    match rule {
        GridRule::Horizontal {
            row,
            col_start,
            col_end,
            ..
        } => {
            if let Some(row) = grid.get_mut(row) {
                row.fill(col_start, (col_start..=col_end).map(|_| '-'));
            }
        }
        GridRule::Vertical {
            col,
            row_start,
            row_end,
            ..
        } => {
            for row in grid.iter_mut().take(row_end + 1).skip(row_start) {
                row.fill(col, ['|']);
            }
        }
    }
}

/// Grid width at which nearly every word fits the space it has on the page.
fn target_cols(words: &[Word]) -> usize {
    let mut ratios: Vec<f32> = words
        .iter()
        .filter_map(|word| {
            let chars = word.text.chars().count();
            (chars >= 2 && word.w > 0.01).then(|| chars as f32 / word.w)
        })
        .collect();
    if ratios.is_empty() {
        return 100;
    }
    ratios.sort_by(f32::total_cmp);
    let p90 = (ratios.len() as f32 * 0.90).ceil() as usize;
    (ratios[p90.min(ratios.len() - 1)].round() as usize).clamp(60, 250)
}

fn median(values: impl Iterator<Item = f32>) -> f32 {
    let mut values: Vec<f32> = values.collect();
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}
