//! From coefficients to samples, with the rounding of the reference decoder
//! (`jidctint.c` of libjpeg), so that every sample is the same.

use super::scan::Block;

/// Weight of each frequency (rows) in the first four samples, times 2^13. The
/// last four mirror them, with the opposite sign for odd frequencies.
const WEIGHTS: [[i32; 4]; 8] = [
    [8192, 8192, 8192, 8192],
    [11363, 9633, 6437, 2260],
    [10703, 4433, -4433, -10703],
    [9633, -2259, -11362, -6436],
    [8192, -8192, -8192, 8192],
    [6437, -11362, 2261, 9633],
    [4433, -10704, 10704, -4433],
    [2260, -6436, 9633, -11363],
];

/// Samples on a side of a block.
pub(super) const SIDE: usize = 8;

/// Magnitude of a block up to which the numbers between the two passes fit in
/// 16 bits: a weight over 2^11 is below 5.66. Real images stay far below.
const NARROW: u32 = 5750;

/// How many rows and columns hold the first `count` coefficients of the file,
/// which go from corner to corner.
#[inline(always)]
fn corner(count: usize) -> usize {
    match count {
        0..=3 => 2,
        4..=10 => 4,
        11..=21 => 6,
        _ => 8,
    }
}

/// Turn a block into eight rows of samples and leave it blank.
pub(super) fn transform(block: &mut Block, samples: &mut [u8], stride: usize) {
    match corner(block.count) {
        _ if block.magnitude > NARROW => wide(block, samples, stride),
        2 => narrow::<2>(block, samples, stride),
        4 => narrow::<4>(block, samples, stride),
        6 => narrow::<6>(block, samples, stride),
        _ => narrow::<8>(block, samples, stride),
    }
}

/// The sample that fills a block of which only the first coefficient is known.
pub(super) fn flat(average: i16) -> u8 {
    ((i32::from(average) + 1028) >> 3).clamp(0, 255) as u8
}

/// Transform a block whose coefficients are all in the first `N` rows and
/// columns.
#[inline(never)]
fn narrow<const N: usize>(block: &mut Block, samples: &mut [u8], stride: usize) {
    both_passes::<N, i16>(block, samples, stride, |sum| sum as i16);
}

/// The same for numbers that only damaged or artificial images hold.
#[cold]
#[inline(never)]
fn wide(block: &mut Block, samples: &mut [u8], stride: usize) {
    both_passes::<8, i32>(block, samples, stride, |sum| sum);
}

/// Transform columns, then rows. `store` keeps the number between the two,
/// which has two more bits than samples.
///
/// The loops have the shape that compilers turn into vectors: this runs for
/// every block with details, and takes three times as long otherwise.
#[inline(always)]
fn both_passes<const N: usize, T: Copy + Default + Into<i32>>(
    block: &mut Block,
    samples: &mut [u8],
    stride: usize,
    store: impl Fn(i32) -> T,
) {
    let mut rows = [[0; 8]; N];
    rows.copy_from_slice(&block.values.as_chunks::<8>().0[..N]);
    block.values[..N * 8].fill(0);
    let mut halfway = [[T::default(); N]; 8];
    for x in 0..N {
        let value = |row: usize| if row < N { i32::from(rows[row][x]) } else { 0 };
        let term = |row: usize, y: usize| value(row) * WEIGHTS[row][y];
        let sum = ((value(0) + value(4)) << 13) + (1 << 10);
        let difference = ((value(0) - value(4)) << 13) + (1 << 10);
        let outer = term(2, 0) + term(6, 0);
        let inner = term(2, 1) + term(6, 1);
        let evens = [
            sum + outer,
            difference + inner,
            difference - inner,
            sum - outer,
        ];
        for (y, even) in evens.into_iter().enumerate() {
            let odd = term(1, y) + term(3, y) + term(5, y) + term(7, y);
            halfway[y][x] = store((even + odd) >> 11);
            halfway[7 - y][x] = store((even - odd) >> 11);
        }
    }
    for (row, samples) in halfway.iter().zip(samples.chunks_mut(stride)) {
        let (mut evens, mut odds) = ([0; 4], [0; 4]);
        for frequency in (0..N).step_by(2) {
            for x in 0..4 {
                evens[x] += row[frequency].into() * WEIGHTS[frequency][x];
            }
            for x in 0..4 {
                odds[x] += row[frequency + 1].into() * WEIGHTS[frequency + 1][x];
            }
        }
        for even in &mut evens {
            // Half a unit to round, and 128 as samples are stored around zero.
            *even += (1i32 << 17) + (128 << 18);
        }
        // Down by 18 bits, in two steps to go through 16 bits.
        let mut sums = [0i16; 8];
        for x in 0..4 {
            sums[x] = ((evens[x] + odds[x]) >> 16) as i16;
        }
        let mut mirrored = [0i16; 4];
        for x in 0..4 {
            mirrored[x] = ((evens[x] - odds[x]) >> 16) as i16;
        }
        for x in 0..4 {
            sums[x + 4] = mirrored[3 - x];
        }
        let mut bytes = [0; 8];
        for x in 0..8 {
            bytes[x] = (sums[x] >> 2).clamp(0, 255) as u8;
        }
        samples[..8].copy_from_slice(&bytes);
    }
}
