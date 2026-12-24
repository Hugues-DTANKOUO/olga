//! Sums of the samples of a page over a grid of cells.
//!
//! The rows of a line of cells are added together first, whole, and only then
//! the columns of each cell: both ways the processor adds many at a time.

/// Largest side of a cell, in pixels: the sum of a whole cell fits in 16 bits.
pub(super) const LARGEST_CELL: usize = 16;

/// How the pixels of a row, or of a column, are shared out between cells.
pub(super) struct Cells {
    /// First pixel of each cell, and the end of the last one.
    pub(super) edges: Vec<usize>,
    /// Widths, and how many cells in a row have them.
    runs: Vec<(usize, usize)>,
}

impl Cells {
    fn new(edges: Vec<usize>) -> Self {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for width in edges.windows(2).map(|edges| edges[1] - edges[0]) {
            match runs.last_mut() {
                Some(run) if run.0 == width => run.1 += 1,
                _ => runs.push((width, 1)),
            }
        }
        Self { edges, runs }
    }

    /// `count` cells as equal as whole pixels allow.
    pub(super) fn shared(pixels: usize, count: usize) -> Self {
        let edges = (0..=count).map(|cell| (cell * pixels).div_ceil(count));
        Self::new(edges.collect())
    }

    /// Cells of `side` pixels, but for the last one.
    pub(super) fn of_side(pixels: usize, side: usize) -> Self {
        let edges = (0..pixels).step_by(side).chain([pixels]);
        Self::new(edges.collect())
    }

    /// The cell of each pixel.
    pub(super) fn of_pixels(&self) -> Vec<u32> {
        let widths = self.edges.windows(2).map(|edges| edges[1] - edges[0]);
        (0..)
            .zip(widths)
            .flat_map(|(cell, width)| std::iter::repeat_n(cell, width))
            .collect()
    }

    /// The pixels of each cell.
    pub(super) fn ranges(&self) -> impl Iterator<Item = std::ops::Range<usize>> {
        self.edges.windows(2).map(|edges| edges[0]..edges[1])
    }

    pub(super) fn widest(&self) -> usize {
        self.runs.iter().map(|run| run.0).max().unwrap_or(1)
    }

    pub(super) fn count(&self) -> usize {
        self.edges.len() - 1
    }

    /// Add up the sums of the columns of each cell.
    pub(super) fn sum<const CHANNELS: usize>(&self, columns: &[u16], cells: &mut [u16]) {
        let (mut columns, _) = columns.as_chunks::<CHANNELS>();
        let (mut cells, _) = cells.as_chunks_mut::<CHANNELS>();
        for &(width, count) in &self.runs {
            let (these, others) = columns.split_at(width * count);
            let (sums, next) = cells.split_at_mut(count);
            // The same loop each time, which the compiler unrolls for the
            // widths in use.
            match width {
                2 => sum_cells(these, 2, sums),
                3 => sum_cells(these, 3, sums),
                4 => sum_cells(these, 4, sums),
                6 => sum_cells(these, 6, sums),
                _ => sum_cells(these, width, sums),
            }
            (columns, cells) = (others, next);
        }
    }

    /// Rounded means of the cells of a line of `height` rows, from their sums.
    pub(super) fn means<const CHANNELS: usize>(
        &self,
        sums: &[u16],
        height: usize,
        means: &mut [u8],
    ) {
        let widest = self.widest();
        write_means(sums, mean_of(widest * height), means);
        let mut start = 0;
        for &(width, count) in &self.runs {
            let samples = start * CHANNELS..(start + count) * CHANNELS;
            start += count;
            if width != widest {
                write_means(
                    &sums[samples.clone()],
                    mean_of(width * height),
                    &mut means[samples],
                );
            }
        }
    }
}

fn write_means(sums: &[u16], mean: impl Fn(u16) -> u8, means: &mut [u8]) {
    for (value, &sum) in means.iter_mut().zip(sums) {
        *value = mean(sum);
    }
}

/// How to get the rounded mean of `count` samples from their sum.
///
/// By multiplication, exact for up to 256 samples: a division of integers
/// does not vectorize.
pub(super) fn mean_of(count: usize) -> impl Fn(u16) -> u8 + Copy {
    const INVERSES: [u32; LARGEST_CELL * LARGEST_CELL + 1] = {
        let mut inverses = [0; LARGEST_CELL * LARGEST_CELL + 1];
        let mut count = 1;
        while count < inverses.len() {
            inverses[count] = (1u32 << 24).div_ceil(count as u32);
            count += 1;
        }
        inverses
    };
    let (half, inverse) = (count as u32 / 2, INVERSES[count]);
    move |sum| (((u32::from(sum) + half) * inverse) >> 24) as u8
}

/// Add up the columns of cells that all have the same width.
#[inline(always)]
pub(super) fn sum_cells<const CHANNELS: usize>(
    columns: &[[u16; CHANNELS]],
    width: usize,
    sums: &mut [[u16; CHANNELS]],
) {
    for (sum, columns) in sums.iter_mut().zip(columns.chunks_exact(width)) {
        *sum = apart(columns.iter().map(side_by_side).sum());
    }
}

/// The channels of a pixel side by side in one word, 16 bits each: they are
/// added all at once, and no sum of a cell overflows into the next one.
#[inline(always)]
pub(super) fn side_by_side<T: Copy + Into<u64>, const CHANNELS: usize>(
    pixel: &[T; CHANNELS],
) -> u64 {
    let channels = pixel.iter().rev();
    channels.fold(0, |word, &value| word << 16 | value.into())
}

/// The channels again, each on its own.
#[inline(always)]
pub(super) fn apart<T: From<u16>, const CHANNELS: usize>(word: u64) -> [T; CHANNELS] {
    std::array::from_fn(|channel| T::from((word >> (16 * channel)) as u16))
}

/// Add up the columns of a few rows of samples.
pub(super) fn sum_rows(rows: &[u8], sums: &mut [u16]) {
    let stride = sums.len();
    let (first, others) = rows.split_at(stride);
    let mut others = others.chunks_exact(stride);
    match (others.next(), others.next()) {
        (Some(second), Some(third)) => {
            for (((sum, &a), &b), &c) in sums.iter_mut().zip(first).zip(second).zip(third) {
                *sum = u16::from(a) + u16::from(b) + u16::from(c);
            }
        }
        (second, _) => {
            for (sum, &a) in sums.iter_mut().zip(first) {
                *sum = u16::from(a);
            }
            others = second.unwrap_or_default().chunks_exact(stride);
        }
    }
    while let Some(row) = others.next() {
        match others.next() {
            Some(next) => {
                for ((sum, &a), &b) in sums.iter_mut().zip(row).zip(next) {
                    *sum += u16::from(a) + u16::from(b);
                }
            }
            None => {
                for (sum, &a) in sums.iter_mut().zip(row) {
                    *sum += u16::from(a);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn means_are_rounded_exactly() {
        for count in 1..=LARGEST_CELL * LARGEST_CELL {
            let mean = mean_of(count);
            for sum in 0..=count * 255 {
                let expected = (sum + count / 2) / count;
                assert_eq!(usize::from(mean(sum as u16)), expected, "{sum} / {count}");
            }
        }
    }

    #[test]
    fn any_number_of_rows_adds_up() {
        let rows: Vec<u8> = (0..16 * 5).map(|i| (i * 53 % 256) as u8).collect();
        for count in 1..=16 {
            let mut sums = [0; 5];
            sum_rows(&rows[..count * 5], &mut sums);
            for (x, &sum) in sums.iter().enumerate() {
                let column = rows[..count * 5].iter().skip(x).step_by(5);
                assert_eq!(
                    sum,
                    column.map(|&s| u16::from(s)).sum::<u16>(),
                    "{count} rows"
                );
            }
        }
    }
}
