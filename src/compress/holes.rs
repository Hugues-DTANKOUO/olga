//! Gives a colour to the cells of a small image where nothing was measured.

use super::painting::position;
use super::sums::{side_by_side, sum_rows};

/// Continue the colours around the holes into them. The holes are all 0, and
/// listed in order. An image without any colour stays as it is.
///
/// The holes take their colour from a half-size version of the image, itself
/// filled the same way.
pub(super) fn fill_holes<const CHANNELS: usize>(
    cells: &mut [[u8; CHANNELS]],
    holes: &[u32],
    (width, height): (usize, usize),
) {
    if holes.is_empty() || holes.len() == cells.len() {
        return;
    }
    let size = (width.div_ceil(2), height.div_ceil(2));
    let (mut half, half_holes) = halve(cells, holes, width);
    fill_holes(&mut half, &half_holes, size);

    // Read the half-size image the way a viewer stretches it.
    let columns: Vec<_> = (0..width).map(|x| position(x, size.0, width)).collect();
    let mut line = vec![0u64; size.0];
    let mut holes = holes;
    while let Some(&hole) = holes.first() {
        let y = hole as usize / width;
        let end = (y + 1) * width;
        let (of_line, others) =
            holes.split_at(holes.partition_point(|&hole| (hole as usize) < end));
        holes = others;
        let (top, bottom, down) = position(y, size.1, height);
        let row = |y: usize| &half[y * size.0..][..size.0];
        for (value, (top, bottom)) in line.iter_mut().zip(row(top).iter().zip(row(bottom))) {
            // 255 * 256 at most in each channel, which has 16 bits.
            *value =
                side_by_side(top) * u64::from(256 - down) + side_by_side(bottom) * u64::from(down);
        }
        let cells = &mut cells[y * width..end];
        for &hole in of_line {
            let x = hole as usize - y * width;
            let (left, right, across) = columns[x];
            let (left, right) = (line[left], line[right]);
            let mix = |left: u64, right: u64| {
                let (left, right) = (left & ALTERNATE, right & ALTERNATE);
                left * u64::from(256 - across) + right * u64::from(across) + HALVES
            };
            cells[x] = in_bytes(mix(left, right), mix(left >> 16, right >> 16));
        }
    }
}

/// Every other channel of a word, which leaves 32 bits to each.
const ALTERNATE: u64 = 0x0000_ffff_0000_ffff;
/// What rounds the upper halves of these to the nearest.
const HALVES: u64 = 0x0000_8000_0000_8000;

/// The upper halves of the channels of two words, one with every other
/// channel and one with those in between.
#[inline(always)]
fn in_bytes<const CHANNELS: usize>(even: u64, odd: u64) -> [u8; CHANNELS] {
    let word = even >> 16 & ALTERNATE | odd & !ALTERNATE;
    std::array::from_fn(|channel| (word >> (16 * channel)) as u8)
}

/// Average the cells that have a colour two by two in both directions, and
/// list the holes that remain.
fn halve<const CHANNELS: usize>(
    cells: &[[u8; CHANNELS]],
    holes: &[u32],
    width: usize,
) -> (Vec<[u8; CHANNELS]>, Vec<u32>) {
    /// Inverses of the number of cells, exact for the sum of four.
    const INVERSES: [u64; 5] = [0, 1 << 16, 1 << 15, (1 << 16) / 3 + 1, 1 << 14];
    let half_width = width.div_ceil(2);
    let mut half = vec![[0; CHANNELS]; half_width * (cells.len() / width).div_ceil(2)];
    let mut half_holes = List::of_at_most(half.len());
    // A blank column, in case the last one is alone.
    let mut sums = vec![[0u16; CHANNELS]; width + 1];
    let mut counts = vec![0u8; width + 1];
    let mut holes = holes.iter().map(|&hole| hole as usize).peekable();
    let lines = half
        .chunks_exact_mut(half_width)
        .zip(cells.chunks(width * 2));
    for (y, (half, cells)) in lines.enumerate() {
        sum_rows(cells.as_flattened(), sums[..width].as_flattened_mut());
        counts[..width].fill((cells.len() / width) as u8);
        let start = y * width * 2;
        while let Some(hole) = holes.next_if(|&hole| hole < start + cells.len()) {
            let x = hole - start;
            counts[if x < width { x } else { x - width }] -= 1;
        }
        let pairs = sums
            .as_chunks::<2>()
            .0
            .iter()
            .zip(counts.as_chunks::<2>().0);
        for (x, (cell, ([a, b], [count, next]))) in half.iter_mut().zip(pairs).enumerate() {
            let sums = side_by_side(a) + side_by_side(b);
            let count = usize::from(count + next);
            let inverse = INVERSES[count.min(4)];
            *cell = in_bytes(
                (sums & ALTERNATE) * inverse,
                (sums >> 16 & ALTERNATE) * inverse,
            );
            half_holes.push_if(count == 0, y * half_width + x);
        }
    }
    (half, half_holes.into_items())
}

/// A list filled without a branch: which cells go into it is anyone's guess,
/// and a wrong guess costs the processor more than the cell.
pub(super) struct List {
    items: Vec<u32>,
    length: usize,
}

impl List {
    pub(super) fn of_at_most(length: usize) -> Self {
        // One more, for the item that is written and not kept.
        Self {
            items: vec![0; length + 1],
            length: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        self.length = 0;
    }

    #[inline(always)]
    pub(super) fn push_if(&mut self, is_kept: bool, item: usize) {
        self.items[self.length] = item as u32;
        self.length += usize::from(is_kept);
    }

    pub(super) fn items(&self) -> &[u32] {
        &self.items[..self.length]
    }

    fn into_items(mut self) -> Vec<u32> {
        self.items.truncate(self.length);
        self.items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(cells: &[u8], width: usize) -> Vec<u8> {
        let mut cells: Vec<[u8; 1]> = cells.iter().map(|&cell| [cell]).collect();
        let holes = (0..).zip(&cells).filter(|(_, cell)| cell[0] == 0);
        let holes: Vec<u32> = holes.map(|(i, _)| i).collect();
        let height = cells.len() / width;
        fill_holes(&mut cells, &holes, (width, height));
        cells.into_flattened()
    }

    #[test]
    fn holes_take_the_only_colour_there_is() {
        for (width, height) in [(1, 9), (9, 1), (2, 2), (7, 5), (16, 9)] {
            for given in 0..width * height {
                let mut cells = vec![0; width * height];
                cells[given] = 201;
                assert_eq!(filled(&cells, width), vec![201; width * height]);
            }
        }
        assert_eq!(filled(&[0; 6], 3), [0; 6]);
    }

    #[test]
    fn colours_stay_and_flow_into_one_another() {
        let mut cells = [0; 64];
        cells[0] = 40;
        cells[63] = 200;
        let line = filled(&cells, 64);
        assert_eq!((line[0], line[63]), (40, 200));
        assert!(line.is_sorted(), "{line:?}");
        assert!((100..140).contains(&line[32]), "{line:?}");
    }
}
