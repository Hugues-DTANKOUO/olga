//! Cell placement in the grid of one HTML table.

use crate::error::WarningKind;

use super::super::types::Reporter;
use super::blocks::{Block, BlockKind, CellSpan};

/// Limits of the HTML specification for `colspan` and `rowspan`.
const MAX_COLSPAN: u32 = 1000;
const MAX_ROWSPAN: u32 = 65_534;

/// Columns taken, below a given row, by a cell of a row above.
#[derive(Debug, Clone, Copy)]
struct Occupied {
    start: u32,
    end: u32,
    /// First row in which the columns are free again.
    until: u32,
}

#[derive(Debug, Default)]
pub(super) struct TableGrid {
    row: u32,
    col: u32,
    is_header_group: bool,
    /// Sorted, disjoint column ranges.
    occupied: Vec<Occupied>,
    /// Ranges opened by the current row, sorted.
    opened: Vec<Occupied>,
    /// Index of the first range that may still cover the current column.
    cursor: usize,
    /// Blocks of the cells spanning several rows of the current group.
    spanning: Vec<usize>,
}

impl TableGrid {
    pub fn start_row(&mut self) {
        self.col = 0;
        self.cursor = 0;
    }

    pub fn end_row(&mut self) {
        self.row += 1;
        let row = self.row;
        let opened = std::mem::take(&mut self.opened);
        if opened.is_empty() && self.occupied.iter().all(|range| range.until > row) {
            return;
        }
        let mut merged: Vec<Occupied> = Vec::with_capacity(self.occupied.len() + opened.len());
        let mut older = std::mem::take(&mut self.occupied).into_iter().peekable();
        let mut newer = opened.into_iter().peekable();
        loop {
            let next = match (older.peek(), newer.peek()) {
                (Some(a), Some(b)) if a.start <= b.start => older.next(),
                (Some(_), None) => older.next(),
                (_, Some(_)) => newer.next(),
                (None, None) => break,
            };
            let Some(range) = next.filter(|range| range.until > row) else {
                continue;
            };
            match merged.last_mut() {
                Some(last) if last.end == range.start && last.until == range.until => {
                    last.end = range.end;
                }
                _ => merged.push(range),
            }
        }
        self.occupied = merged;
    }

    /// Enter a row group, returning whether the enclosing one was a header.
    pub fn start_group(&mut self, is_header: bool, blocks: &mut [Block]) -> bool {
        self.end_spans(blocks);
        std::mem::replace(&mut self.is_header_group, is_header)
    }

    pub fn end_group(&mut self, outer_is_header: bool, blocks: &mut [Block]) {
        self.end_spans(blocks);
        self.is_header_group = outer_is_header;
    }

    /// Cells do not span beyond their row group: cut the ones that would.
    pub fn end_spans(&mut self, blocks: &mut [Block]) {
        self.occupied.clear();
        for index in self.spanning.drain(..) {
            let cell = match blocks.get_mut(index).map(|block| &mut block.kind) {
                Some(BlockKind::Cell(cell)) => cell,
                Some(BlockKind::Image {
                    cell: Some(cell), ..
                }) => cell,
                _ => continue,
            };
            let rows_left = self.row.saturating_sub(cell.row).max(1);
            cell.rowspan = cell.rowspan.min(rows_left);
        }
    }

    /// Place the next cell of the current row. `block` is where its content
    /// will be.
    pub fn place_cell(
        &mut self,
        is_header: bool,
        rowspan: Option<&str>,
        colspan: Option<&str>,
        block: usize,
        report: &mut Reporter,
    ) -> CellSpan {
        while let Some(range) = self.occupied.get(self.cursor)
            && range.start <= self.col
        {
            if range.end > self.col {
                self.col = range.end;
            }
            self.cursor += 1;
        }

        let (row, col) = (self.row, self.col);
        let mut span = |name: &str, value: Option<&str>, max: u32| {
            let parsed = value.and_then(parse_non_negative).unwrap_or(1);
            if parsed > max {
                report.push(
                    WarningKind::TruncatedContent,
                    format!(
                        "HTML table {name}={parsed} at row {row}, col {col} was clamped to {max}"
                    ),
                );
            }
            parsed.min(max)
        };
        let colspan = span("colspan", colspan, MAX_COLSPAN).max(1);
        // `rowspan="0"` means down to the end of the row group.
        let rowspan = match span("rowspan", rowspan, MAX_ROWSPAN) {
            0 => u32::MAX,
            rows => rows,
        };

        self.col = col.saturating_add(colspan);
        if rowspan > 1 {
            self.spanning.push(block);
            self.opened.push(Occupied {
                start: col,
                end: self.col,
                until: row.saturating_add(rowspan),
            });
        }
        CellSpan {
            is_header: is_header || self.is_header_group,
            row,
            col,
            rowspan,
            colspan,
        }
    }
}

/// The HTML rules for integers: leading digits count, whatever follows them is
/// ignored. Values out of range are brought back to it.
pub(super) fn parse_html_integer(value: &str) -> Option<i32> {
    let value = value.trim_start();
    let (is_negative, digits) = match value.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let magnitude = digits[..end].parse().unwrap_or(i32::MAX);
    Some(if is_negative { -magnitude } else { magnitude })
}

fn parse_non_negative(value: &str) -> Option<u32> {
    u32::try_from(parse_html_integer(value)?).ok()
}
