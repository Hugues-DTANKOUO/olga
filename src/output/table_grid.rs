//! Decides which rows and columns of a table a dense rendering shows.
//!
//! Cells carry their real coordinates, and a spreadsheet can hold two values a
//! million rows apart. Laying such a table out in full would allocate, and
//! print, the void between them.

use std::ops::RangeInclusive;

/// Rows and columns to lay out, in order, as indices of the source table.
pub(crate) struct GridAxes {
    pub(crate) rows: Vec<u32>,
    pub(crate) cols: Vec<u32>,
}

/// Empty slots tolerated per real cell before empty rows and columns go.
const MAX_SLOTS_PER_CELL: u64 = 32;
/// Tables below this many slots are always laid out in full.
const ALWAYS_DENSE_SLOTS: u64 = 4096;

impl GridAxes {
    /// Pick the axes for `cells`, given as `(row, col)`.
    ///
    /// The grid spans the used rows and columns. Blank ones in between stay
    /// when the table is reasonably filled and go otherwise. `None` means that
    /// even then the grid would be mostly void: the caller lists the cells
    /// instead.
    pub(crate) fn fit(cells: impl Iterator<Item = (u32, u32)>) -> Option<Self> {
        let (mut rows, mut cols): (Vec<u32>, Vec<u32>) = cells.unzip();
        let budget = (rows.len() as u64 * MAX_SLOTS_PER_CELL).max(ALWAYS_DENSE_SLOTS);
        rows.sort_unstable();
        rows.dedup();
        cols.sort_unstable();
        cols.dedup();
        let row_range = *rows.first()?..=*rows.last()?;
        let col_range = *cols.first()?..=*cols.last()?;
        let extent = |range: &RangeInclusive<u32>| u64::from(range.end() - range.start()) + 1;

        if extent(&row_range) * extent(&col_range) <= budget {
            return Some(Self {
                rows: row_range.collect(),
                cols: col_range.collect(),
            });
        }
        (rows.len() as u64 * cols.len() as u64 <= budget).then_some(Self { rows, cols })
    }

    /// `true` when positions in the grid are positions in the table.
    pub(crate) fn is_complete(&self) -> bool {
        let last_is_count =
            |axis: &[u32]| axis.last().is_some_and(|&l| l as usize + 1 == axis.len());
        last_is_count(&self.rows) && last_is_count(&self.cols)
    }

    /// Slot of a table cell in the grid.
    pub(crate) fn slot(&self, row: u32, col: u32) -> Option<(usize, usize)> {
        Some((
            self.rows.binary_search(&row).ok()?,
            self.cols.binary_search(&col).ok()?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filled_table_keeps_its_blank_rows() {
        let axes = GridAxes::fit([(0, 0), (1, 0), (3, 1)].into_iter()).unwrap();
        assert_eq!(axes.rows, [0, 1, 2, 3]);
        assert!(axes.is_complete());
    }

    #[test]
    fn distant_cells_do_not_allocate_the_void_between_them() {
        let axes = GridAxes::fit([(0, 0), (1_048_575, 16_383)].into_iter()).unwrap();
        assert_eq!(axes.rows, [0, 1_048_575]);
        assert_eq!(axes.slot(1_048_575, 16_383), Some((1, 1)));
        assert!(!axes.is_complete());
        assert!(GridAxes::fit((0..100_000).map(|i| (i, i))).is_none());
    }
}
