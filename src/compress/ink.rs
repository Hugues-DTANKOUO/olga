//! Tells the ink of a scanned page from its paper.

use super::bitmap::Bitmap;
use super::layers::scaled;
use super::raster::{Plane, Raster, Stretched};

/// How much each pixel stands out from the paper around it.
///
/// The paper is what is lightest nearby. Following it locally is what lets
/// faint text on a clean page and dark text in a shadow both stand out.
pub(super) fn contrast_with_paper(page: &Raster, dpi: f64) -> Plane {
    /// Pixels over which the paper is most often uniform.
    const CHUNK: usize = 64;
    let mut contrast = page.darkest_channel();
    let paper = contrast
        .block_average(block_side(dpi))
        .median()
        .maximum(4)
        .blur(3)
        .blur(3);
    let paper = Stretched::new(
        &paper.values,
        (paper.width, paper.height),
        1,
        (page.width, page.height),
    );
    let mut paper_row = vec![0; page.width];
    for (y, row) in contrast.values.chunks_exact_mut(page.width).enumerate() {
        paper.row(y, &mut paper_row);
        let papers = paper_row.chunks(CHUNK);
        for (values, papers) in row.chunks_mut(CHUNK).zip(papers) {
            subtract_paper(values, papers);
        }
    }
    contrast
}

/// Turn values into how much darker they are than the paper, out of 255.
fn subtract_paper(values: &mut [u8], paper: &[u8]) {
    /// Below this the paper is so dark that contrast means nothing.
    const DARKEST_PAPER: u8 = 60;
    let uniform = paper[0];
    if paper.iter().fold(0, |all, paper| all | (paper ^ uniform)) == 0 {
        // Exact for numbers this small.
        let scale = (255u32 << 16).div_ceil(u32::from(uniform.max(DARKEST_PAPER)));
        for value in values {
            let darker = u32::from(uniform.saturating_sub(*value));
            *value = ((darker * scale) >> 16) as u8;
        }
        return;
    }
    for (value, &paper) in values.iter_mut().zip(paper) {
        // Exact as well, and unlike a division of integers it vectorizes.
        let darker = f32::from(paper.saturating_sub(*value));
        *value = (darker * 255.0 / f32::from(paper.max(DARKEST_PAPER))) as u8;
    }
}

/// Ink stands out clearly from the paper, compared with the ink around it:
/// the edge of a black letter is as dark as the heart of a pale one.
///
/// It also stands out from the grain of the paper, which is strong on a gray
/// or tinted background.
pub(super) fn find_ink(contrast: &Plane, dpi: f64) -> (Bitmap, Limits) {
    /// How many times the grain of the calmest block ink exceeds. The grain
    /// of the other blocks reaches two or three times as far.
    const ABOVE_GRAIN: u32 = 4;
    /// The paper is looked for among as many blocks as in
    /// [`contrast_with_paper`].
    const PAPER_NEARBY: usize = 4;
    let step = block_side(dpi);
    let peaks = contrast.block_maximum(step);
    // The calmest block nearby is bare paper: all it shows is its grain.
    let mut calm = peaks.clone();
    calm.values.iter_mut().for_each(|peak| *peak = !*peak);
    let calm = calm.maximum(PAPER_NEARBY);
    let grain = calm
        .values
        .iter()
        .map(|&calm| (u32::from(!calm) * ABOVE_GRAIN).min(STRONGEST_LIMIT.into()) as u8)
        .collect();
    let limits = Limits::new(&peaks, step, grain);
    (ink_above(contrast, &limits), limits)
}

/// The pixels whose contrast is above the limit of their block.
pub(super) fn ink_above(contrast: &Plane, limits: &Limits) -> Bitmap {
    let step = limits.step;
    let mut ink = Bitmap::blank(contrast.width, contrast.height);
    let mut spread_limits = vec![0; (limits.across + 1) * step.max(WIDEST_BLOCK)];
    for (y, line) in contrast.values.chunks_exact(contrast.width).enumerate() {
        if y % step == 0 {
            spread(limits.row(y), step, &mut spread_limits);
        }
        above(line, &spread_limits, ink.row_mut(y));
    }
    ink
}

/// Where nothing reaches this contrast there is no ink.
pub(super) const FAINTEST_INK: u8 = 42;

/// Contrasts an edge may be cut at.
const WEAKEST_LIMIT: u8 = 20;
const STRONGEST_LIMIT: u8 = 90;

/// The contrast above which a pixel is ink, for each square block of a page.
pub(super) struct Limits {
    /// Side of a block.
    pub(super) step: usize,
    /// Blocks in a row.
    pub(super) across: usize,
    pub(super) values: Vec<u8>,
    /// What the grain of the paper reaches in each block.
    pub(super) grain: Vec<u8>,
}

impl Limits {
    /// The limits for ink whose strongest contrast in each block is `peaks`.
    pub(super) fn new(peaks: &Plane, step: usize, grain: Vec<u8>) -> Self {
        let strongest = peaks.maximum(1);
        let values = strongest
            .values
            .iter()
            .zip(&grain)
            .map(|(&strongest, &grain)| match strongest {
                0..FAINTEST_INK => u8::MAX,
                _ => {
                    let edge = (u32::from(strongest) * 42 / 100) as u8;
                    edge.max(grain).clamp(WEAKEST_LIMIT, STRONGEST_LIMIT)
                }
            })
            .collect();
        Self {
            step,
            across: strongest.width,
            values,
            grain,
        }
    }

    /// The same blocks with another limit for each, except where there is no
    /// ink at all.
    pub(super) fn replaced(&self, limit: impl Fn(usize) -> u8) -> Self {
        let values = self.values.iter().enumerate();
        Self {
            values: values
                .map(|(i, &old)| if old == u8::MAX { old } else { limit(i) })
                .collect(),
            grain: Vec::new(),
            ..*self
        }
    }

    /// The limits of the blocks that hold row `y`.
    pub(super) fn row(&self, y: usize) -> &[u8] {
        &self.values[y / self.step * self.across..][..self.across]
    }
}

/// Side of the blocks a page is cut into to look for its paper.
fn block_side(dpi: f64) -> usize {
    scaled(3.0, dpi).min(WIDEST_BLOCK)
}

/// What a sum of [`Plane::block_average`] can hold.
const WIDEST_BLOCK: usize = 16;

/// Repeat every value `step` times.
fn spread(values: &[u8], step: usize, out: &mut [u8]) {
    for (i, &value) in values.iter().enumerate() {
        // The next value overwrites what is too much.
        if let Some(out) = out[i * step..].first_chunk_mut::<WIDEST_BLOCK>() {
            *out = [value; WIDEST_BLOCK];
        }
    }
}

/// Set the bits of the values above their limit.
fn above(values: &[u8], limits: &[u8], bits: &mut [u64]) {
    let (blocks, rest) = values.as_chunks::<64>();
    for ((bits, values), limits) in bits.iter_mut().zip(blocks).zip(limits.as_chunks().0) {
        *bits = above_of_64(values, limits);
    }
    if let (Some(bits), [_, ..]) = (bits.last_mut(), rest) {
        let start = values.len() - rest.len();
        *bits = rest
            .iter()
            .zip(&limits[start..])
            .fold(0, |bits, (value, limit)| {
                bits << 1 | u64::from(value > limit)
            })
            << (64 - rest.len());
    }
}

fn above_of_64(values: &[u8; 64], limits: &[u8; 64]) -> u64 {
    // Most of the page is far from any ink.
    if limits == &[u8::MAX; 64] {
        return 0;
    }
    let mut above = [0; 64];
    for i in 0..64 {
        above[i] = u8::from(values[i] > limits[i]);
    }
    // The product brings the low bits of the bytes together, in order, in the
    // highest byte.
    above.as_chunks().0.iter().fold(0, |bits, &above| {
        bits << 8 | u64::from_le_bytes(above).wrapping_mul(0x8040_2010_0804_0201) >> 56
    })
}
