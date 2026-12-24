//! Averages the scan of a page over the cells in which it is compared.

use super::bitmap::Bitmap;
use super::layers::scaled;
use super::raster::Raster;
use super::sums::{Cells, LARGEST_CELL, sum_rows};

/// The scan, averaged over small cells: about the detail one sees at reading
/// distance. The exact softness of a letter's edge does not matter, a missing
/// or altered line does.
pub(super) struct ScanCells {
    /// Side of a cell, in pixels of the page.
    pub(super) side: usize,
    pub(super) columns: usize,
    /// Mean of each cell and channel, in sixteenths of a level.
    pub(super) means: Vec<i16>,
    /// Share of each cell that is ink, and ink kept apart, out of [`WHOLE`].
    pub(super) ink: Vec<u16>,
    pub(super) apart: Option<Vec<u16>>,
}

pub(super) const WHOLE: u32 = 1 << 15;

impl ScanCells {
    pub(super) fn new(page: &Raster, dpi: f64, ink: &Bitmap, apart: Option<&Bitmap>) -> Self {
        /// Smallest side of a cell, in pixels. In fewer of them, where a
        /// letter falls on the grid of pixels counts as a difference.
        const SMALLEST: usize = 4;
        let side = scaled(4.0, dpi).clamp(SMALLEST, LARGEST_CELL);
        Self {
            side,
            columns: page.width.div_ceil(side),
            means: match page.channels {
                1 => cell_means::<1>(page, side),
                _ => cell_means::<3>(page, side),
            },
            ink: shares(ink, side),
            apart: apart.map(|apart| shares(apart, side)),
        }
    }
}

fn cell_means<const CHANNELS: usize>(page: &Raster, side: usize) -> Vec<i16> {
    let stride = page.width * CHANNELS;
    let columns = Cells::of_side(page.width, side);
    let mut sums = vec![0u16; stride];
    let mut totals = vec![0u16; columns.count() * CHANNELS];
    let mut means = Vec::with_capacity(page.height.div_ceil(side) * totals.len());
    for rows in page.samples.chunks(stride * side) {
        sum_rows(rows, &mut sums);
        columns.sum::<CHANNELS>(&sums, &mut totals);
        let height = rows.len() / stride;
        let mut add = |totals: &[u16], width: usize| {
            let inverse = (16u32 << 16) / (width * height) as u32;
            means.extend(
                totals
                    .iter()
                    .map(|&t| ((u32::from(t) * inverse + (1 << 15)) >> 16) as i16),
            );
        };
        // Only the last cell may be narrower.
        let (whole, last) = totals.split_at(totals.len() - CHANNELS);
        add(whole, side);
        add(last, page.width - (columns.count() - 1) * side);
    }
    means
}

/// The share of ink in each cell.
fn shares(ink: &Bitmap, side: usize) -> Vec<u16> {
    let (columns, rows) = (ink.width().div_ceil(side), ink.height().div_ceil(side));
    let mut counts = vec![0u32; columns * rows];
    for y in 0..ink.height() {
        let counts = &mut counts[y / side * columns..][..columns];
        for (i, &word) in ink.row(y).iter().enumerate() {
            let mut word = word;
            while word != 0 {
                let column = (i * 64 + word.leading_zeros() as usize) / side;
                // The pixels of the word past the end of the cell.
                let past = match (column + 1) * side - i * 64 {
                    end @ 0..64 => u64::MAX >> end,
                    _ => 0,
                };
                counts[column] += (word & !past).count_ones();
                word &= past;
            }
        }
    }
    let of_width = |column| side.min(ink.width() - column * side);
    let of_height = |row| side.min(ink.height() - row * side);
    counts
        .iter()
        .enumerate()
        .map(|(cell, &count)| match count {
            0 => 0,
            _ => {
                let pixels = of_width(cell % columns) * of_height(cell / columns);
                (count * WHOLE / pixels as u32) as u16
            }
        })
        .collect()
}
