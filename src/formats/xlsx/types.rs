//! Internal types used during XLSX sheet processing.

use std::collections::BTreeMap;

/// Represents a merged cell range parsed from `<mergeCells>`.
#[derive(Debug, Clone)]
pub(crate) struct MergedRange {
    /// Top-left row (0-based).
    pub start_row: u32,
    /// Top-left column (0-based).
    pub start_col: u32,
    /// Number of rows spanned.
    pub rowspan: u32,
    /// Number of columns spanned.
    pub colspan: u32,
}

/// Native SpreadsheetML table metadata parsed from `tableParts` / `table*.xml`.
#[derive(Debug, Clone)]
pub(crate) struct NativeTable {
    /// Top-left row of the table ref (0-based).
    pub start_row: u32,
    /// Top-left column of the table ref (0-based).
    pub start_col: u32,
    /// Bottom-right row of the table ref (0-based, inclusive).
    pub end_row: u32,
    /// Bottom-right column of the table ref (0-based, inclusive).
    pub end_col: u32,
    /// Number of header rows declared by the native table.
    pub header_row_count: u32,
}

impl NativeTable {
    /// Check if a cell belongs to the table range.
    pub fn contains(&self, row: u32, col: u32) -> bool {
        row >= self.start_row && row <= self.end_row && col >= self.start_col && col <= self.end_col
    }

    /// Check if a cell falls inside a declared header row.
    pub fn is_header_cell(&self, row: u32, col: u32) -> bool {
        self.contains(row, col)
            && self.header_row_count > 0
            && row < self.start_row.saturating_add(self.header_row_count)
    }
}

/// Native hyperlink range metadata parsed from sheet XML / relationships.
#[derive(Debug, Clone)]
pub(crate) struct SheetHyperlink {
    pub start_row: u32,
    pub start_col: u32,
    pub end_row: u32,
    pub end_col: u32,
    pub target: String,
}

impl SheetHyperlink {
    pub fn contains(&self, row: u32, col: u32) -> bool {
        row >= self.start_row && row <= self.end_row && col >= self.start_col && col <= self.end_col
    }
}

/// Native per-sheet SpreadsheetML metadata used to build a logical grid contract.
#[derive(Debug, Clone, Default)]
pub(crate) struct SheetNativeMetadata {
    /// Merged cell ranges declared by the sheet.
    pub merged: Vec<MergedRange>,
    /// Native table declarations for the sheet.
    pub native_tables: Vec<NativeTable>,
    /// Native hyperlink declarations for the sheet.
    pub hyperlinks: Vec<SheetHyperlink>,
    /// Cell comments keyed by (row, col). Ordered for determinism.
    ///
    /// Merges the two OOXML comment systems at this layer:
    ///
    /// - Legacy notes from `xl/comments{N}.xml` (rel-type
    ///   `…/2006/relationships/comments`).
    /// - Modern threaded comments from `xl/threadedComments/threadedComment{N}.xml`
    ///   (rel-type `.../2017/10/relationships/threadedComment`), joined
    ///   with author resolution via `xl/persons/person{N}.xml`.
    ///
    /// When both reference the same cell, threaded wins (richer and
    /// canonical in modern Excel 365 files).
    pub comments: BTreeMap<(u32, u32), String>,
}

/// Per-sheet processing context.
#[derive(Debug)]
pub(crate) struct SheetContext {
    /// Sheet index (0-based), used as the "page" number in Primitives.
    pub page: u32,
    /// Total number of rows with data (for Y normalization).
    pub total_rows: u32,
    /// Total number of columns with data (for X normalization).
    pub total_cols: u32,
    /// Merged cell ranges for this sheet.
    pub merged: Vec<MergedRange>,
    /// Native SpreadsheetML table declarations.
    pub native_tables: Vec<NativeTable>,
    /// Native hyperlink declarations.
    pub hyperlinks: Vec<SheetHyperlink>,
    /// Cell comments resolved from either legacy or threaded parts.
    pub comments: BTreeMap<(u32, u32), String>,
    merge_index: RowIndex,
    hyperlink_index: RowIndex,
}

/// Finds the ranges that cover a row without scanning all of them.
///
/// A sheet holds one lookup per cell and may declare thousands of merges, so
/// a linear scan makes extraction quadratic.
#[derive(Debug, Default)]
struct RowIndex {
    /// `(first_row, last_row, position)` sorted by first row.
    ranges: Vec<(u32, u32, usize)>,
    /// Greatest last row among `ranges[..=i]`: where a backward walk can stop.
    reach: Vec<u32>,
}

impl RowIndex {
    fn new(rows: impl Iterator<Item = (u32, u32)>) -> Self {
        let mut ranges: Vec<_> = rows
            .enumerate()
            .map(|(position, (first, last))| (first, last, position))
            .collect();
        ranges.sort_unstable();
        let reach = ranges
            .iter()
            .scan(0, |reach, &(_, last, _)| {
                *reach = last.max(*reach);
                Some(*reach)
            })
            .collect();
        Self { ranges, reach }
    }

    /// Positions of the ranges covering `row`, in no particular order.
    fn covering(&self, row: u32) -> impl Iterator<Item = usize> + '_ {
        let end = self.ranges.partition_point(|&(first, _, _)| first <= row);
        (0..end)
            .rev()
            .take_while(move |&i| self.reach[i] >= row)
            .filter(move |&i| self.ranges[i].1 >= row)
            .map(|i| self.ranges[i].2)
    }
}

impl SheetContext {
    /// Build a sheet context from raw dimensions and parsed SpreadsheetML metadata.
    ///
    /// OOXML `<row hidden="true"/>` and `<col hidden="true"/>` are
    /// *UI-visibility* signals — they control whether Excel's grid hides
    /// the row/column in the spreadsheet view — not authorial signals that
    /// the values should be excluded from extraction. Mainstream readers
    /// (`pandas.read_excel` via openpyxl, `calamine`, Apache POI,
    /// LibreOffice's converters) surface hidden-cell values unconditionally,
    /// because the values remain part of the workbook's data regardless of
    /// whether they are rendered on screen. Treating `hidden="true"` as an
    /// extraction filter silently drops authored content (e.g. a hidden
    /// "GST/QST" column in a budget sheet) that every other extractor emits.
    ///
    /// The sheet context therefore ignores the hidden flags entirely:
    /// positioning and emission treat every row and column as present.
    pub fn new(page: u32, total_rows: u32, total_cols: u32, metadata: SheetNativeMetadata) -> Self {
        let merge_index = RowIndex::new(
            metadata
                .merged
                .iter()
                .map(|m| (m.start_row, m.start_row + m.rowspan - 1)),
        );
        let hyperlink_index =
            RowIndex::new(metadata.hyperlinks.iter().map(|h| (h.start_row, h.end_row)));

        Self {
            page,
            total_rows: total_rows.max(1),
            total_cols: total_cols.max(1),
            merged: metadata.merged,
            native_tables: metadata.native_tables,
            hyperlinks: metadata.hyperlinks,
            comments: metadata.comments,
            merge_index,
            hyperlink_index,
        }
    }

    /// Resolved comment text for a cell, if any.
    pub fn comment_for_cell(&self, row: u32, col: u32) -> Option<&str> {
        self.comments.get(&(row, col)).map(|s| s.as_str())
    }

    fn merges_covering(&self, row: u32, col: u32) -> impl Iterator<Item = &MergedRange> {
        self.merge_index
            .covering(row)
            .map(|i| &self.merged[i])
            .filter(move |m| (m.start_col..m.start_col + m.colspan).contains(&col))
    }

    /// Check if a cell at (row, col) is the top-left origin of a merge.
    /// Returns (rowspan, colspan) if merged, or (1, 1) if not.
    ///
    /// Hidden rows and columns count toward the span because they remain part
    /// of the merge geometry.
    pub fn merge_span(&self, row: u32, col: u32) -> (u32, u32) {
        self.merges_covering(row, col)
            .find(|m| (m.start_row, m.start_col) == (row, col))
            .map_or((1, 1), |m| (m.rowspan, m.colspan))
    }

    /// Check if a cell is inside a merge but NOT the origin — should be skipped.
    pub fn is_merged_non_origin(&self, row: u32, col: u32) -> bool {
        self.merges_covering(row, col)
            .any(|m| (m.start_row, m.start_col) != (row, col))
    }

    /// Resolve the native table containing a cell, if any.
    pub fn native_table_for_cell(&self, row: u32, col: u32) -> Option<&NativeTable> {
        self.native_tables
            .iter()
            .find(|table| table.contains(row, col))
    }

    pub fn hyperlink_for_cell(&self, row: u32, col: u32) -> Option<&str> {
        // The first declared link wins where ranges overlap.
        self.hyperlink_index
            .covering(row)
            .filter(|&i| self.hyperlinks[i].contains(row, col))
            .min()
            .map(|i| self.hyperlinks[i].target.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_index_agrees_with_a_linear_scan() {
        let ranges = [(5, 5), (0, 9), (3, 4), (3, 3), (12, 20), (9, 12), (0, 0)];
        let index = RowIndex::new(ranges.iter().copied());
        for row in 0..25 {
            let mut found: Vec<_> = index.covering(row).collect();
            found.sort_unstable();
            let expected: Vec<_> = (0..ranges.len())
                .filter(|&i| (ranges[i].0..=ranges[i].1).contains(&row))
                .collect();
            assert_eq!(found, expected, "row {row}");
        }
    }
}
