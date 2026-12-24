//! The first half of a reduction: fewer rows, as wide as they were.

use super::resample::{ROUNDING, product, to_sample};

/// Samples handled together. Enough for the compiler to use whole registers,
/// few enough for many blocks to be bare paper.
const BLOCK: usize = 48;
/// Rows of the image looked at together: one bit of a word for each.
const SPAN: usize = 64;

/// Reduces the height of an image, a few rows after the others.
pub(super) struct Shorter<'a> {
    samples: &'a [u8],
    stride: usize,
    /// The row that the first bit of `changes` tells about.
    first: usize,
    /// Rows of the image looked at so far.
    seen: usize,
    /// For each block of samples, the rows that differ there from the one
    /// above.
    changes: Vec<u64>,
}

/// How many rows of the result to make at once, for them to draw from at most
/// [`SPAN`] rows of the image: the more there are, the more they share.
pub(super) fn batch(rows: &[(usize, Vec<i16>)]) -> usize {
    [16, 8, 4]
        .into_iter()
        .find(|&count| rows.chunks(count).all(|rows| span(rows).len() <= SPAN))
        .unwrap_or(4)
}

/// The rows of the image that some rows of the result draw from.
fn span(rows: &[(usize, Vec<i16>)]) -> std::ops::Range<usize> {
    match (rows.first(), rows.last()) {
        (Some((first, _)), Some((last, weights))) => *first..last + weights.len(),
        _ => 0..0,
    }
}

impl<'a> Shorter<'a> {
    pub(super) fn new(samples: &'a [u8], stride: usize) -> Self {
        Self {
            samples,
            stride,
            first: 0,
            // Nothing is above the first one.
            seen: 1,
            changes: vec![0; stride.div_ceil(BLOCK)],
        }
    }

    fn line(&self, y: usize) -> &'a [u8] {
        &self.samples[y * self.stride..][..self.stride]
    }

    /// Make the next `rows`, given by the first row of the image they draw
    /// from and the weights of the following ones.
    pub(super) fn rows(&mut self, rows: &[(usize, Vec<i16>)], out: &mut [u8]) {
        let span = span(rows);
        if span.len() > SPAN {
            for ((first, weights), out) in rows.iter().zip(out.chunks_exact_mut(self.stride)) {
                let lines = self.samples[first * self.stride..].chunks_exact(self.stride);
                mix_rows(lines, weights, out);
            }
            return;
        }
        let gone = (span.start - self.first) as u32;
        for changes in &mut self.changes {
            *changes = changes.checked_shr(gone).unwrap_or(0);
        }
        self.first = span.start;
        for y in self.seen.max(span.start)..span.end {
            note_changes(
                self.line(y - 1),
                self.line(y),
                y - span.start,
                &mut self.changes,
            );
        }
        self.seen = span.end;

        // Right wherever nothing changes.
        for ((first, _), out) in rows.iter().zip(out.chunks_exact_mut(self.stride)) {
            out.copy_from_slice(self.line(*first));
        }
        let mut lines = [[0; BLOCK]; SPAN];
        for (block, &changes) in self.changes.iter().enumerate() {
            // The first row may differ from one above that is not used.
            if changes >> 1 != 0 {
                self.mix_block(block, changes, rows, &mut lines, out);
            }
        }
    }

    /// Make a block of samples of all the `rows`.
    fn mix_block(
        &self,
        block: usize,
        changes: u64,
        rows: &[(usize, Vec<i16>)],
        lines: &mut [[i16; BLOCK]; SPAN],
        out: &mut [u8],
    ) {
        let left = block * BLOCK;
        let width = BLOCK.min(self.stride - left);
        let above = |row: usize| changes & (u64::MAX >> (SPAN - 1 - row));
        // Lines before this one are widened already, or not needed.
        let mut widened = 0;
        for ((first, weights), out) in rows.iter().zip(out.chunks_exact_mut(self.stride)) {
            let top = first - self.first;
            let bottom = top + weights.len();
            if above(top) == above(bottom - 1) {
                continue;
            }
            let missing = widened.max(top)..bottom;
            for (line, row) in lines[missing.clone()].iter_mut().zip(missing) {
                widen(&self.line(self.first + row)[left..left + width], line);
            }
            widened = bottom;
            let (lines, out) = (&lines[top..bottom], &mut out[left..left + width]);
            if let Some(out) = out.first_chunk_mut() {
                mix(lines, weights, out);
            } else {
                let mut block = [0; BLOCK];
                mix(lines, weights, &mut block);
                out.copy_from_slice(&block[..width]);
            }
        }
    }
}

/// Set bit `row` for the blocks where `line` differs from the one above.
fn note_changes(above: &[u8], line: &[u8], row: usize, changes: &mut [u64]) {
    let (above, above_end) = above.as_chunks::<BLOCK>();
    let (line, line_end) = line.as_chunks::<BLOCK>();
    if let Some(changes) = changes.get_mut(line.len()) {
        *changes |= u64::from(above_end != line_end) << row;
    }
    for ((changes, above), line) in changes.iter_mut().zip(above).zip(line) {
        *changes |= u64::from(!same(above, line)) << row;
    }
}

/// `a == b`, a little faster.
fn same(a: &[u8; BLOCK], b: &[u8; BLOCK]) -> bool {
    let words = a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0);
    let word = |bytes: &[u8; 8]| u64::from_ne_bytes(*bytes);
    words.fold(0, |all, (a, b)| all | (word(a) ^ word(b))) == 0
}

fn widen(samples: &[u8], out: &mut [i16; BLOCK]) {
    if let Some(samples) = samples.first_chunk::<BLOCK>() {
        for i in 0..BLOCK {
            out[i] = i16::from(samples[i]);
        }
    } else {
        for (out, &sample) in out.iter_mut().zip(samples) {
            *out = i16::from(sample);
        }
    }
}

/// Weigh and add blocks of samples, as many as there are weights.
fn mix(lines: &[[i16; BLOCK]], weights: &[i16], out: &mut [u8; BLOCK]) {
    match weights.len() {
        9 => mix_all::<9>(lines, weights, out),
        11 => mix_all::<11>(lines, weights, out),
        13 => mix_all::<13>(lines, weights, out),
        15 => mix_all::<15>(lines, weights, out),
        17 => mix_all::<17>(lines, weights, out),
        _ => {
            for (i, out) in out.iter_mut().enumerate() {
                let products = lines
                    .iter()
                    .zip(weights)
                    .map(|(line, &w)| product(line[i], w));
                *out = to_sample(ROUNDING + products.sum::<i32>());
            }
        }
    }
}

/// Weigh and add `TAPS` blocks. On its own, with sizes known to the compiler,
/// this becomes one loop that keeps everything in registers.
#[inline(never)]
fn mix_all<const TAPS: usize>(lines: &[[i16; BLOCK]], weights: &[i16], out: &mut [u8; BLOCK]) {
    let (Some(lines), Some(weights)) = (lines.first_chunk::<TAPS>(), weights.first_chunk::<TAPS>())
    else {
        return;
    };
    for i in 0..BLOCK {
        let mut sum = ROUNDING;
        for tap in 0..TAPS {
            sum += product(lines[tap][i], weights[tap]);
        }
        out[i] = to_sample(sum);
    }
}

/// Weigh and add whole rows, when each draws from very many.
fn mix_rows<'a>(lines: impl Iterator<Item = &'a [u8]>, weights: &[i16], out: &mut [u8]) {
    let mut sums = vec![ROUNDING; out.len()];
    for (line, &weight) in lines.zip(weights) {
        for (sum, &sample) in sums.iter_mut().zip(line) {
            *sum += product(sample, weight);
        }
    }
    for (out, sum) in out.iter_mut().zip(sums) {
        *out = to_sample(sum);
    }
}
