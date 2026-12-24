//! One-bit images, 64 pixels to a word.

use std::ops::Range;

/// A one-bit image: 1 is ink, 0 is paper.
///
/// Each row takes a whole number of words. The leftmost pixel is the highest
/// bit of the first word, as in the formats that store such images, and the
/// bits past the end of a row are always 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Bitmap {
    width: usize,
    height: usize,
    /// Words in a row.
    stride: usize,
    words: Vec<u64>,
}

impl Bitmap {
    /// An image without ink.
    pub(super) fn blank(width: usize, height: usize) -> Self {
        let stride = width.div_ceil(64);
        Self {
            width,
            height,
            stride,
            words: vec![0; stride * height],
        }
    }

    /// Pack an image of one byte per pixel, in which anything but 0 is ink.
    #[cfg(test)]
    pub(super) fn from_pixels(width: usize, height: usize, pixels: &[u8]) -> Self {
        let mut bitmap = Self::blank(width, height);
        for (y, row) in pixels.chunks_exact(width.max(1)).take(height).enumerate() {
            for (word, pixels) in bitmap.row_mut(y).iter_mut().zip(row.chunks(64)) {
                let bits = pixels
                    .iter()
                    .fold(0, |bits, &pixel| bits << 1 | u64::from(pixel != 0));
                *word = bits << (64 - pixels.len());
            }
        }
        bitmap
    }

    /// Read an image of one bit per pixel in which 0 is black, as PDF stores
    /// it: each row takes a whole number of bytes.
    pub(super) fn from_samples(width: usize, height: usize, samples: &[u8]) -> Self {
        let mut bitmap = Self::blank(width, height);
        let last = bitmap.last_word();
        let rows = samples.chunks_exact(width.div_ceil(8).max(1));
        for (y, samples) in rows.take(height).enumerate() {
            let row = bitmap.row_mut(y);
            for (word, samples) in row.iter_mut().zip(samples.chunks(8)) {
                let mut bytes = [0; 8];
                bytes[..samples.len()].copy_from_slice(samples);
                *word = !u64::from_be_bytes(bytes);
            }
            if let Some(word) = row.last_mut() {
                *word &= last;
            }
        }
        bitmap
    }

    /// The bits of the last word of a row that are pixels.
    fn last_word(&self) -> u64 {
        !0 << (self.stride * 64 - self.width)
    }

    /// One byte per pixel, 0 or 1.
    #[cfg(test)]
    pub(super) fn to_pixels(&self) -> Vec<u8> {
        (0..self.height)
            .flat_map(|y| {
                let row = self.row(y);
                (0..self.width).map(|x| (row[x / 64] >> (63 - x % 64) & 1) as u8)
            })
            .collect()
    }

    pub(super) fn width(&self) -> usize {
        self.width
    }

    pub(super) fn height(&self) -> usize {
        self.height
    }

    pub(super) fn row(&self, y: usize) -> &[u64] {
        &self.words[y * self.stride..(y + 1) * self.stride]
    }

    /// The words of a row. The bits past its end must stay 0.
    pub(super) fn row_mut(&mut self, y: usize) -> &mut [u64] {
        &mut self.words[y * self.stride..(y + 1) * self.stride]
    }

    /// Number of pixels of ink.
    pub(super) fn count(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// The ink of a row, as ranges of pixels from left to right.
    pub(super) fn runs(&self, y: usize) -> Runs<'_> {
        Runs {
            row: self.row(y),
            read: 0,
            word: 0,
        }
    }

    /// Turn a range of pixels of a row into paper.
    pub(super) fn clear(&mut self, y: usize, pixels: Range<usize>) {
        let row = self.row_mut(y);
        let mut start = pixels.start;
        while start < pixels.end {
            let end = pixels.end.min((start / 64 + 1) * 64);
            row[start / 64] &= !(!0 >> (64 - (end - start)) << ((64 - end % 64) % 64));
            start = end;
        }
    }

    /// Remove isolated dots and fill isolated holes: scanner noise that costs
    /// a lot to code and shows nothing.
    pub(super) fn despeckled(&self) -> Self {
        let mut clean = Self::blank(self.width, self.height);
        // Three rows, with a blank word on each side so that every word has
        // two neighbours.
        let mut lines = [const { Vec::new() }; 3];
        for line in &mut lines {
            line.resize(self.stride + 2, 0);
        }
        let [above, middle, below] = &mut lines;
        if self.height > 0 {
            middle[1..=self.stride].copy_from_slice(self.row(0));
        }
        for y in 0..self.height {
            if y + 1 < self.height {
                below[1..=self.stride].copy_from_slice(self.row(y + 1));
            } else {
                below.fill(0);
            }
            // Holes to fill have ink beside them: a blank row stays blank.
            if !is_blank(middle) {
                let (above, middle, below) = (moved(above), moved(middle), moved(below));
                for (i, out) in clean.row_mut(y).iter_mut().enumerate() {
                    *out = despeckle([above(i), middle(i), below(i)]);
                }
            }
            std::mem::swap(above, middle);
            std::mem::swap(middle, below);
        }
        clean
    }

    /// The ink and every pixel within `radius` of it, in both directions.
    pub(super) fn dilated(&self, radius: usize) -> Self {
        let mut wide = Self::blank(self.width, self.height);
        let mut line = vec![0; self.stride];
        let last = self.last_word();
        for y in 0..self.height {
            if is_blank(self.row(y)) {
                continue;
            }
            line.copy_from_slice(self.row(y));
            widen(&mut line, radius.min(self.width));
            if let Some(word) = line.last_mut() {
                *word &= last;
            }
            let (top, bottom) = (y.saturating_sub(radius), y.saturating_add(radius));
            for y in top..self.height.min(bottom.saturating_add(1)) {
                for (out, word) in wide.row_mut(y).iter_mut().zip(&line) {
                    *out |= word;
                }
            }
        }
        wide
    }
}

pub(super) fn is_blank(row: &[u64]) -> bool {
    row.iter().fold(0, |all, word| all | word) == 0
}

/// For a word of a row that has a blank word on each side: the word between
/// its copies moved by one pixel to the right and to the left.
fn moved(row: &[u64]) -> impl Fn(usize) -> [u64; 3] {
    // Slices of one length, which the compiler vectorizes.
    let len = row.len() - 2;
    let (before, words, after) = (&row[..len], &row[1..][..len], &row[2..][..len]);
    move |i| {
        let word = words[i];
        [
            word >> 1 | before[i] << 63,
            word,
            word << 1 | after[i] >> 63,
        ]
    }
}

/// A word without its isolated dots and holes, from the three rows around it
/// as [`moved`] gives them.
#[inline(always)]
fn despeckle([above, middle, below]: [[u64; 3]; 3]) -> u64 {
    let around = [
        above[0], above[1], above[2], middle[0], middle[2], below[0], below[1], below[2],
    ];
    // Whether, of the neighbours seen so far, some are ink, all are, and all
    // but one are.
    let (mut some, mut all, mut all_but_one) = (0, !0, 0);
    for ink in around {
        some |= ink;
        all_but_one = all_but_one & ink | all & !ink;
        all &= ink;
    }
    middle[1] & some | all | all_but_one
}

/// Spread the ink of a row by `radius` pixels on each side.
fn widen(row: &mut [u64], radius: usize) {
    let mut reach = 0;
    while reach < radius {
        // Each pixel now reaches `reach` pixels away. A copy may be one pixel
        // further without leaving a gap, even beside an edge, where only one
        // side of the pixel is left.
        let shift = (reach + 1).min(radius - reach).min(63);
        let mut before = 0;
        for i in 0..row.len() {
            let word = row[i];
            let after = row.get(i + 1).copied().unwrap_or(0);
            row[i] |= word >> shift | before << (64 - shift);
            row[i] |= word << shift | after >> (64 - shift);
            before = word;
        }
        reach += shift;
    }
}

/// See [`Bitmap::runs`].
pub(super) struct Runs<'a> {
    row: &'a [u64],
    /// Number of words read, and what is left of the last one.
    read: usize,
    word: u64,
}

impl Iterator for Runs<'_> {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Range<usize>> {
        while self.word == 0 {
            self.word = *self.row.get(self.read)?;
            self.read += 1;
        }
        let skipped = self.word.leading_zeros();
        let start = (self.read - 1) * 64 + skipped as usize;
        // Follow the ink until the first word it does not fill.
        self.word |= !(!0 >> skipped);
        while self.word == !0 {
            let Some(&word) = self.row.get(self.read) else {
                self.word = 0;
                return Some(start..self.row.len() * 64);
            };
            self.word = word;
            self.read += 1;
        }
        let ink = self.word.leading_ones();
        self.word &= !0 >> ink;
        Some(start..(self.read - 1) * 64 + ink as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_keeps_every_pixel() {
        for (width, height) in [(1, 1), (63, 3), (64, 2), (65, 5), (200, 7)] {
            let pixels: Vec<u8> = (0..width * height)
                .map(|i| u8::from(i * 7 % 11 < 4))
                .collect();
            let bitmap = Bitmap::from_pixels(width, height, &pixels);
            assert_eq!(bitmap.to_pixels(), pixels);
            assert_eq!(bitmap.count(), pixels.iter().filter(|&&p| p == 1).count());
        }
    }

    /// Sizes that end inside, at the edge of and just after a word.
    const SIZES: [(usize, usize); 9] = [
        (1, 1),
        (2, 1),
        (1, 7),
        (3, 3),
        (63, 9),
        (64, 5),
        (65, 6),
        (128, 4),
        (200, 31),
    ];

    /// Images of every density, from no ink to nothing else.
    fn samples(width: usize, height: usize) -> impl Iterator<Item = Vec<u8>> {
        [0, 3, 20, 50, 85, 97, 100].into_iter().map(move |percent| {
            let mut noise = 1u32;
            let draw = || {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                u8::from((noise >> 16) % 100 < percent)
            };
            std::iter::repeat_with(draw).take(width * height).collect()
        })
    }

    /// Ink within `radius` of a pixel, itself included.
    fn ink_around(pixels: &[u8], width: usize, i: usize, radius: usize) -> usize {
        let (x, y) = (i % width, i / width);
        let rows = y.saturating_sub(radius)..(y + radius + 1).min(pixels.len() / width);
        rows.flat_map(|y| {
            &pixels[y * width..][x.saturating_sub(radius)..(x + radius + 1).min(width)]
        })
        .map(|&pixel| usize::from(pixel))
        .sum()
    }

    #[test]
    fn samples_of_a_pdf_are_ink_where_they_are_0() {
        for (width, height) in SIZES {
            for pixels in samples(width, height) {
                // The bits that fill the last byte mean nothing, whatever
                // they are.
                for filler in [0, 1] {
                    let packed: Vec<u8> = pixels
                        .chunks(width)
                        .flat_map(|row| row.chunks(8))
                        .map(|pixels| {
                            let bit = |i| pixels.get(i).map_or(filler, |&pixel| 1 - pixel);
                            (0..8).fold(0, |byte, i| byte << 1 | bit(i))
                        })
                        .collect();
                    assert_eq!(
                        Bitmap::from_samples(width, height, &packed),
                        Bitmap::from_pixels(width, height, &pixels)
                    );
                }
            }
        }
    }

    #[test]
    fn isolated_dots_go_and_isolated_holes_are_filled() {
        for (width, height) in SIZES {
            for pixels in samples(width, height) {
                let clean = Bitmap::from_pixels(width, height, &pixels).despeckled();
                let expected: Vec<u8> = (0..pixels.len())
                    .map(|i| match ink_around(&pixels, width, i, 1) {
                        0..2 => 0,
                        7.. => 1,
                        _ => pixels[i],
                    })
                    .collect();
                assert_eq!(clean, Bitmap::from_pixels(width, height, &expected));
            }
        }
    }

    #[test]
    fn dilation_reaches_exactly_the_radius() {
        for (width, height) in SIZES {
            for pixels in samples(width, height) {
                let bitmap = Bitmap::from_pixels(width, height, &pixels);
                for radius in [0, 1, 2, 3, 4, 5, 6, 70, 300] {
                    let expected: Vec<u8> = (0..pixels.len())
                        .map(|i| u8::from(ink_around(&pixels, width, i, radius) > 0))
                        .collect();
                    let expected = Bitmap::from_pixels(width, height, &expected);
                    assert_eq!(bitmap.dilated(radius), expected, "{width} {radius}");
                }
                assert_eq!(bitmap.dilated(usize::MAX), bitmap.dilated(300));
            }
        }
    }

    #[test]
    fn runs_hold_all_the_ink_and_are_as_long_as_possible() {
        for (width, height) in SIZES {
            for pixels in samples(width, height) {
                let mut bitmap = Bitmap::from_pixels(width, height, &pixels);
                for (y, row) in pixels.chunks(width).enumerate() {
                    let expected: Vec<Range<usize>> = (0..width)
                        .filter(|&x| row[x] == 1 && (x == 0 || row[x - 1] == 0))
                        .map(|x| x..x + row[x..].iter().take_while(|&&pixel| pixel == 1).count())
                        .collect();
                    assert_eq!(bitmap.runs(y).collect::<Vec<_>>(), expected);
                    // Without every other one, the rest is untouched.
                    for run in expected.iter().step_by(2) {
                        bitmap.clear(y, run.clone());
                    }
                    let kept: Vec<_> = expected.into_iter().skip(1).step_by(2).collect();
                    assert_eq!(bitmap.runs(y).collect::<Vec<_>>(), kept);
                }
            }
        }
    }
}
