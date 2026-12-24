//! Finds where the ink of a bitmap is dense.

use super::bitmap::Bitmap;
use super::words::bits;

/// Side of the tiles a page is looked at in: a byte of a word.
const TILE: usize = 8;

/// The pixels of `among` around which more than `share` of the pixels, out of
/// 255, are ink, in a square window of `radius` pixels on each side.
///
/// Few pages have such places, and few tiles of them: the number of pixels in
/// the tiles around tells most of them apart, without looking at each pixel.
pub(super) fn dense_places(ink: &Bitmap, among: &Bitmap, radius: usize, share: u8) -> Bitmap {
    /// A window and a tile fit in a word. No page is looked at in so much
    /// detail that it matters.
    const WIDEST: usize = (64 - TILE) / 2;
    let radius = radius.min(WIDEST);
    let window = Window {
        ink,
        radius,
        threshold: 2 * u32::from(share) + 1,
    };
    let mut dense = Bitmap::blank(ink.width(), ink.height());
    let stride = ink.width().div_ceil(64);
    let reach = radius.div_ceil(TILE);
    let tiles = tile_counts(ink);
    let tile_columns = stride * TILE;
    let mut around = vec![0u16; tile_columns + 2 * reach];
    for (row, y) in (0..ink.height()).step_by(TILE).enumerate() {
        let lines = y..ink.height().min(y + TILE);
        let mut candidates = vec![0u64; stride];
        for y in lines.clone() {
            for (all, word) in candidates.iter_mut().zip(among.row(y)) {
                *all |= word;
            }
        }
        if candidates.iter().all(|&word| word == 0) {
            continue;
        }
        around.fill(0);
        let first = row.saturating_sub(reach);
        let rows = tiles[first * tile_columns..].chunks_exact(tile_columns);
        for counts in rows.take(row + reach + 1 - first) {
            for (sum, &count) in around[reach..].iter_mut().zip(counts) {
                *sum += u16::from(count);
            }
        }
        for (i, word) in candidates
            .iter()
            .enumerate()
            .filter(|(_, word)| **word != 0)
        {
            for (tile, _) in word
                .to_be_bytes()
                .iter()
                .enumerate()
                .filter(|(_, b)| **b != 0)
            {
                let column = i * TILE + tile;
                let count: u32 = around[column..][..=2 * reach]
                    .iter()
                    .map(|&c| u32::from(c))
                    .sum();
                if window.may_be_dense(count, column * TILE, y) {
                    let shift = 56 - 8 * tile;
                    for (y, found) in lines.clone().zip(window.tile(column * TILE, y)) {
                        dense.row_mut(y)[i] |= u64::from(found) << shift & among.row(y)[i];
                    }
                }
            }
        }
    }
    dense
}

/// Number of pixels of ink in each tile.
fn tile_counts(ink: &Bitmap) -> Vec<u8> {
    let columns = ink.width().div_ceil(64) * TILE;
    let mut counts = vec![0; columns * ink.height().div_ceil(TILE)];
    for y in 0..ink.height() {
        let counts = &mut counts[y / TILE * columns..][..columns];
        for (counts, &word) in counts.as_chunks_mut::<TILE>().0.iter_mut().zip(ink.row(y)) {
            if word != 0 {
                // The number of bits of each byte, all at once.
                let pairs = word - (word >> 1 & 0x5555_5555_5555_5555);
                let fours = (pairs & 0x3333_3333_3333_3333) + (pairs >> 2 & 0x3333_3333_3333_3333);
                let bytes = (fours + (fours >> 4)) & 0x0f0f_0f0f_0f0f_0f0f;
                *counts = (u64::from_be_bytes(*counts) + bytes).to_be_bytes();
            }
        }
    }
    counts
}

/// A square window that moves over a bitmap.
struct Window<'a> {
    ink: &'a Bitmap,
    radius: usize,
    /// Smallest dense share of the window, out of 510.
    threshold: u32,
}

impl Window<'_> {
    /// Pixels of the page in the window around one of its pixels.
    fn length(&self, at: usize, size: usize) -> usize {
        (at + self.radius + 1).min(size) - at.saturating_sub(self.radius)
    }

    fn is_dense(&self, count: u32, area: usize) -> bool {
        count * 510 >= self.threshold * area as u32
    }

    /// Whether some window of the tile at (`x`, `y`) can be dense, when the
    /// tiles they touch hold `count` pixels of ink.
    fn may_be_dense(&self, count: u32, x: usize, y: usize) -> bool {
        let shortest = |start: usize, size: usize| {
            let last = (start + TILE).min(size) - 1;
            self.length(start, size).min(self.length(last, size))
        };
        let area = shortest(x, self.ink.width()) * shortest(y, self.ink.height());
        count > 0 && self.is_dense(count, area)
    }

    /// The pixels of the tile at (`x`, `y`) where the window is dense, a row
    /// to a byte.
    fn tile(&self, x: usize, y: usize) -> [u8; TILE] {
        /// Eight pixels as eight bytes.
        const SPREAD: [u64; 256] = {
            let mut spread = [0; 256];
            let mut byte = 0;
            while byte < 256 {
                let mut pixels = [0; 8];
                let mut pixel = 0;
                while pixel < 8 {
                    pixels[pixel] = (byte >> (7 - pixel) & 1) as u8;
                    pixel += 1;
                }
                spread[byte] = u64::from_ne_bytes(pixels);
                byte += 1;
            }
            spread
        };
        let (width, height) = (self.ink.width(), self.ink.height());
        let reach = 2 * self.radius + 1;
        let span = x.saturating_sub(self.radius)..(x + TILE + self.radius).min(width);
        // Pixels of the window before the first one of the page.
        let before = self.radius - (x - span.start);
        let line = |y: usize| {
            let pixels = bits(self.ink.row(y), span.clone());
            (pixels << (64 - before - span.len())).to_be_bytes()
        };
        // Ink of each column over the height of the window, a byte each.
        let words = (reach + TILE - 1).div_ceil(8);
        let mut columns = [0u64; 8];
        let move_over = |columns: &mut [u64; 8], y: usize, change: fn(u64, u64) -> u64| {
            for (column, byte) in columns[..words].iter_mut().zip(line(y)) {
                *column = change(*column, SPREAD[usize::from(byte)]);
            }
        };
        for y in y.saturating_sub(self.radius)..(y + self.radius).min(height) {
            move_over(&mut columns, y, |column, pixels| column + pixels);
        }
        let columns_inside = TILE.min(width - x);
        let lengths: [usize; TILE] =
            std::array::from_fn(|i| self.length((x + i).min(width - 1), width));
        let mut dense = [0; TILE];
        for (dense, y) in dense.iter_mut().zip(y..height) {
            if y + self.radius < height {
                move_over(&mut columns, y + self.radius, |column, pixels| {
                    column + pixels
                });
            }
            let counts = columns.map(u64::to_ne_bytes);
            let counts = counts.as_flattened();
            let tall = self.length(y, height);
            let mut count: u32 = counts[..reach - 1].iter().map(|&c| u32::from(c)).sum();
            for i in 0..columns_inside {
                count += u32::from(counts[i + reach - 1]);
                if self.is_dense(count, lengths[i] * tall) {
                    *dense |= 0x80 >> i;
                }
                count -= u32::from(counts[i]);
            }
            if let Some(top) = y.checked_sub(self.radius) {
                move_over(&mut columns, top, |column, pixels| column - pixels);
            }
        }
        dense
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bitmap whose ink comes in patches of all densities.
    fn patchy(width: usize, height: usize) -> Bitmap {
        let mut noise = 1u32;
        let pixels: Vec<u8> = (0..width * height)
            .map(|i| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let patch = (i % width / 23 * 7 + i / width / 19 * 3) as u32 % 11;
                u8::from((noise >> 24) % 10 < patch)
            })
            .collect();
        Bitmap::from_pixels(width, height, &pixels)
    }

    #[test]
    fn the_places_are_those_that_counting_finds() {
        for (width, height) in [(1, 1), (7, 9), (63, 20), (64, 8), (65, 70), (150, 97)] {
            let ink = patchy(width, height);
            let pixels = ink.to_pixels();
            for (radius, share) in [(1, 30), (6, 76), (14, 12), (14, 140), (28, 100)] {
                let found = dense_places(&ink, &ink, radius, share).to_pixels();
                for (i, &found) in found.iter().enumerate() {
                    let (x, y) = (i % width, i / width);
                    let columns = x.saturating_sub(radius)..width.min(x + radius + 1);
                    let rows = y.saturating_sub(radius)..height.min(y + radius + 1);
                    let area = columns.len() * rows.len();
                    let count: usize = rows
                        .flat_map(|y| pixels[y * width..][columns.clone()].iter())
                        .map(|&pixel| usize::from(pixel))
                        .sum();
                    // As a mean of samples of 0 and 255, rounded.
                    let mean = (count * 255 + area / 2) / area;
                    let expected = pixels[i] == 1 && mean > usize::from(share);
                    assert_eq!(
                        found == 1,
                        expected,
                        "{width}x{height} {radius} {share} {x},{y}"
                    );
                }
            }
        }
    }
}
