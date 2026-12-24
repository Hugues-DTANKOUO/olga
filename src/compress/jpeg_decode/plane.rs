//! A component of the image while it is decoded.

use super::header::Tables;
use super::scan::Block;
use super::transform::{self, SIDE};

/// Rows kept above the present ones, to stretch colours across the border.
pub(super) const ABOVE: usize = 2;

/// The rows of a component that a row of units covers, and what is needed
/// from the previous one.
pub(super) struct Plane<'a> {
    pub(super) tables: Tables<'a>,
    /// First coefficient of the previous block, which the next one builds on.
    pub(super) average: i32,
    /// Blocks in a unit, across and down.
    pub(super) sampling: (usize, usize),
    stride: usize,
    samples: Vec<u8>,
}

impl<'a> Plane<'a> {
    pub(super) fn new(tables: Tables<'a>, sampling: (usize, usize), units: usize) -> Self {
        let stride = units * sampling.0 * SIDE;
        Self {
            tables,
            average: 0,
            sampling,
            stride,
            samples: vec![0; stride * (ABOVE + sampling.1 * SIDE)],
        }
    }

    /// Place of the first sample of a block of the present row of units.
    pub(super) fn place(&self, x: usize, y: usize) -> usize {
        (ABOVE + y * SIDE) * self.stride + x * SIDE
    }

    /// Transform a block to the samples from `start` on.
    #[inline(always)]
    pub(super) fn put(&mut self, block: &mut Block, start: usize) {
        transform::transform(block, &mut self.samples[start..], self.stride);
    }

    /// Fill a block that has only an average. Returns its samples.
    #[inline(always)]
    pub(super) fn fill_block(&mut self, average: i16, start: usize) -> u8 {
        self.fill(average, start, (SIDE, SIDE))
    }

    /// Fill unit `column` with the last average. Returns its samples.
    #[inline(always)]
    pub(super) fn repeat(&mut self, column: usize) -> u8 {
        let average = self.average.wrapping_mul(self.tables.average_step()) as i16;
        let size = (self.sampling.0 * SIDE, self.sampling.1 * SIDE);
        self.fill(average, ABOVE * self.stride + column * size.0, size)
    }

    #[inline(always)]
    fn fill(&mut self, average: i16, start: usize, size: (usize, usize)) -> u8 {
        let sample = transform::flat(average);
        let samples = &mut self.samples[start..];
        match size {
            // Most of a page: known sizes make this a few instructions.
            (16, 16) => fill::<16, 16>(sample, samples, self.stride),
            (8, 8) => fill::<8, 8>(sample, samples, self.stride),
            (width, height) => {
                for row in samples.chunks_mut(self.stride).take(height) {
                    row[..width].fill(sample);
                }
            }
        }
        sample
    }

    /// Row `y` of the present ones. The first `ABOVE` are the last ones of the
    /// previous unit.
    pub(super) fn row(&self, y: usize) -> &[u8] {
        &self.samples[y * self.stride..][..self.stride]
    }

    pub(super) fn keep_last_rows(&mut self) {
        let end = self.samples.len();
        self.samples.copy_within(end - ABOVE * self.stride.., 0);
    }
}

#[inline(always)]
fn fill<const WIDTH: usize, const HEIGHT: usize>(sample: u8, samples: &mut [u8], stride: usize) {
    // One check for all rows.
    let samples = &mut samples[..stride * (HEIGHT - 1) + WIDTH];
    for row in 0..HEIGHT {
        if let Some(row) = samples.get_mut(row * stride..row * stride + WIDTH) {
            row.copy_from_slice(&[sample; WIDTH]);
        }
    }
}
