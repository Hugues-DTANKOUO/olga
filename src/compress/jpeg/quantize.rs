//! Rounds frequencies to multiples of a step, and drops those that take more
//! room than they are worth.

use super::transform::{Block, SCALE};

/// Quantization table for a quality of 50, by N. Robidoux for ImageMagick.
/// It is symmetric, and serves lightness and colours alike.
const TABLE: [u16; 64] = [
    16, 16, 16, 18, 25, 37, 56, 85, //
    16, 17, 20, 27, 34, 40, 53, 75, //
    16, 20, 24, 31, 43, 62, 91, 135, //
    18, 27, 31, 40, 53, 74, 106, 156, //
    25, 34, 43, 53, 69, 94, 131, 189, //
    37, 40, 62, 74, 94, 124, 169, 238, //
    56, 53, 91, 106, 131, 169, 226, 311, //
    85, 75, 135, 156, 189, 238, 311, 418,
];

/// The frequencies of a block in the order of the file, slowest first.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// The step of every frequency, in the order of the file. Quality goes from 1
/// to 100, on the scale of libjpeg.
pub(super) fn steps(quality: u8) -> [u16; 64] {
    let quality = u32::from(quality.clamp(1, 100));
    let percent = if quality < 50 {
        5000 / quality
    } else {
        200 - 2 * quality
    };
    ZIGZAG.map(|at| {
        let step = (u32::from(TABLE[usize::from(at)]) * percent + 50) / 100;
        step.clamp(1, 32767) as u16
    })
}

/// A frequency that is not zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Coefficient {
    /// Place in the order of the file, from 1 to 63.
    pub(super) place: u8,
    /// Number of steps, from -1023 to 1023.
    pub(super) level: i16,
}

/// Bits that it is worth spending on a block to spare it an error of one step
/// in one of the slowest frequencies. The others have longer steps, and are
/// worth more in proportion.
///
/// They are shared among the large frequencies of the block, as mozjpeg does:
/// an error shows on plain paper, not along the edge of a letter.
const WORTH: f32 = 100.0;

pub(super) struct Quantizer {
    /// Half a step, by place in the block: up to that, a frequency is dropped.
    halves: [i16; 64],
    /// Place in the file, by place in the block.
    places: [u8; 64],
    /// By place in the file.
    frequencies: [Frequency; 64],
    /// What a block with some number of large frequencies gives to each.
    shares: [f32; 65],
    /// Averages of a black and of a white block, in steps.
    black: f32,
    white: f32,
}

#[derive(Clone, Copy)]
struct Frequency {
    /// Place in the block.
    at: u8,
    /// Steps in a unit.
    inverse: f32,
    /// Bits that sparing an error of one step is worth.
    worth: f32,
}

impl Quantizer {
    pub(super) fn new(steps: &[u16; 64]) -> Self {
        let mut halves = [i16::MAX; 64];
        let mut places = [0; 64];
        let first = f32::from(steps[0]);
        let frequencies = std::array::from_fn(|place| {
            let (row, column) = (ZIGZAG[place] / 8, ZIGZAG[place] % 8);
            // Blocks come transposed.
            let at = 8 * column + row;
            let scale = SCALE[usize::from(row)] * SCALE[usize::from(column)];
            let step = f64::from(steps[place]) * scale;
            places[usize::from(at)] = place as u8;
            if place > 0 {
                halves[usize::from(at)] = (step / 2.0).min(f64::from(i16::MAX)) as i16;
            }
            Frequency {
                at,
                inverse: (1.0 / step) as f32,
                worth: WORTH * f32::from(steps[place]) / first,
            }
        });
        Self {
            halves,
            places,
            frequencies,
            shares: std::array::from_fn(|count| {
                // Even more for the few that shape the plainest paper.
                let count = count.max(1) as f32;
                (1.0 + 2.0 / (count * count)) / count
            }),
            black: -128.0 * 8.0 / first,
            white: 127.0 * 8.0 / first,
        }
    }

    /// Average of a block, in steps, given that of the block before.
    #[inline(always)]
    pub(super) fn average(&self, block: &Block, previous: i16) -> i16 {
        /// Repeating the average of the block before spares bits, but steps
        /// show on plain paper: only when it is hardly further from the truth.
        const SAME: f32 = 0.08;
        let exact = f32::from(block[0][0]) * self.frequencies[0].inverse;
        // What is whiter than white is painted white: it is no error.
        let error = |level: i16| {
            let error = f32::from(level).max(self.black).min(self.white) - exact;
            error * error
        };
        // Conversions round towards zero, so make it positive.
        const LIFT: i16 = 2048;
        let below = (exact + f32::from(LIFT)) as i16 - LIFT;
        let nearest = if error(below + 1) < error(below) {
            below + 1
        } else {
            below
        };
        if error(previous) - error(nearest) < SAME {
            previous
        } else {
            nearest
        }
    }

    /// Add the other frequencies of a block to `out`, but for those that cost
    /// more than their error. Whether the block before had none changes what
    /// this one costs.
    ///
    /// Each frequency is judged as it comes, given those already kept. Looking
    /// for the best choice of all, as mozjpeg does, spares 2% more bytes and
    /// doubles the time.
    #[inline(always)]
    pub(super) fn frequencies(&self, block: &Block, after_empty: bool, out: &mut Vec<Coefficient>) {
        /// Bits that end a block, and those that interrupt a run of empty ones.
        const END: f32 = 3.0;
        const INTERRUPT: f32 = 7.0;

        // Most blocks of paper stop here.
        let mut large = self.large(block);
        if large == 0 {
            return;
        }
        let share = self.shares[large.count_ones() as usize];
        let mut count = out.len();
        let mut previous = 0;
        let mut cost = if after_empty { END + INTERRUPT } else { END };
        // The block may end after any frequency.
        let mut best = (0.0, count);
        while large != 0 {
            let place = large.trailing_zeros() as u8;
            large &= large - 1;
            let Frequency { at, inverse, worth } = self.frequencies[usize::from(place)];
            let worth = worth * share;
            let value = block.as_flattened()[usize::from(at)];
            let exact = f32::from(value.unsigned_abs()) * inverse;
            // A smaller level is a little shorter.
            let level = (exact + 0.5 - 0.5 / worth) as i16;
            let level = level.clamp(1, 1023);
            let size = 16 - level.leading_zeros() as usize;
            let bits = BITS[size][usize::from(place - previous - 1) % 64];
            // Against the error of leaving a zero.
            let kept = f32::from(level);
            let gain = kept * (2.0 * exact - kept) * worth;
            // No branch here: nothing could predict it.
            out.truncate(count);
            out.push(Coefficient {
                place,
                level: if value < 0 { -level } else { level },
            });
            let pays = gain >= bits;
            count += usize::from(pays);
            previous = if pays { place } else { previous };
            cost += if pays { bits - gain } else { 0.0 };
            best = if cost < best.0 { (cost, count) } else { best };
        }
        out.truncate(best.1);
    }

    /// The frequencies above half a step, one bit each, slowest first.
    #[inline(always)]
    fn large(&self, block: &Block) -> u64 {
        let mut large = [0u8; 64];
        for ((large, value), &half) in large.iter_mut().zip(block.as_flattened()).zip(&self.halves)
        {
            *large = u8::from(value.wrapping_abs() > half);
        }
        let mut bits = 0;
        for (large, places) in large
            .as_chunks::<8>()
            .0
            .iter()
            .zip(self.places.as_chunks::<8>().0)
        {
            let mut large = u64::from_le_bytes(*large);
            while large != 0 {
                bits |= 1 << places[large.trailing_zeros() as usize / 8];
                large &= large - 1;
            }
        }
        bits
    }
}

/// Usual number of bits for a level, by its size in bits and by the number of
/// zeros before: its code, then itself. The real codes are made for each
/// image, but only once its levels are known.
static BITS: [[f32; 64]; 11] = {
    /// Codes measured on scans, for levels of one, two, and three bits.
    const CODES: [[f32; 16]; 3] = [
        [
            1.8, 3.5, 5.0, 5.8, 6.3, 6.8, 7.3, 8.0, 8.8, 8.6, 9.4, 9.3, 10.2, 9.6, 13.0, 15.0,
        ],
        [
            2.4, 5.0, 7.7, 8.5, 9.8, 9.5, 11.5, 10.5, 12.8, 11.0, 13.0, 11.0, 13.8, 14.0, 15.0,
            15.0,
        ],
        [
            3.0, 6.4, 9.7, 10.5, 13.0, 11.0, 13.0, 11.5, 13.5, 12.0, 14.5, 13.5, 15.0, 15.0, 16.0,
            16.0,
        ],
    ];
    /// Code for sixteen zeros, and what each bit past three adds to a code.
    const ZEROS: f32 = 14.0;
    const LONGER: f32 = 1.2;
    let mut bits = [[0.0; 64]; 11];
    let mut size = 1;
    while size <= 10 {
        let known = if size < 3 { size } else { 3 };
        let mut zeros = 0;
        while zeros < 64 {
            bits[size][zeros] = CODES[known - 1][zeros % 16]
                + (size - known) as f32 * LONGER
                + (zeros / 16) as f32 * ZEROS
                + size as f32;
            zeros += 1;
        }
        size += 1;
    }
    bits
};

#[cfg(test)]
mod tests {
    use super::*;

    /// What is kept of a block, given its frequencies in steps by place in the
    /// file.
    fn kept(frequencies: &[(u8, f64)], after_empty: bool) -> Vec<(u8, i16)> {
        let steps = steps(60);
        let mut block = [[0; 8]; 8];
        for &(place, size) in frequencies {
            let at = ZIGZAG[usize::from(place)];
            let (row, column) = (usize::from(at / 8), usize::from(at % 8));
            let step = f64::from(steps[usize::from(place)]) * SCALE[row] * SCALE[column];
            block[column][row] = (size * step).round() as i16;
        }
        let mut out = Vec::new();
        Quantizer::new(&steps).frequencies(&block, after_empty, &mut out);
        out.iter().map(|c| (c.place, c.level)).collect()
    }

    #[test]
    fn frequencies_are_rounded_to_steps() {
        let strong = [(1, 20.2), (2, -7.9), (5, 3.1), (63, -4.0)];
        assert_eq!(kept(&strong, false), [(1, 20), (2, -8), (5, 3), (63, -4)]);
        assert_eq!(kept(&[(1, 0.4), (9, -0.49)], false), []);
    }

    #[test]
    fn faint_frequencies_are_dropped_when_they_cost_too_much() {
        // It is dearer to interrupt a run of empty blocks.
        assert_eq!(kept(&[(1, 0.52)], false), [(1, 1)]);
        assert_eq!(kept(&[(1, 0.52)], true), []);
        // And to come after many zeros, in a busy block.
        let busy = |place| {
            let mut block: Vec<_> = (1..=12).map(|place| (place, 5.0)).collect();
            block.push((place, 0.75));
            kept(&block, false).len()
        };
        assert_eq!(busy(13), 13);
        assert_eq!(busy(40), 12);
    }

    #[test]
    fn white_paper_keeps_its_average() {
        let steps = steps(60);
        let quantizer = Quantizer::new(&steps);
        let average = |exact: f64, previous| {
            let mut block = [[0; 8]; 8];
            block[0][0] = (exact * f64::from(steps[0]) * SCALE[0] * SCALE[0]).round() as i16;
            quantizer.average(&block, previous)
        };
        assert_eq!(average(10.4, 3), 10);
        assert_eq!(average(-10.6, 3), -11);
        // Hardly further than the nearest.
        assert_eq!(average(10.48, 11), 11);
        assert_eq!(average(10.4, 11), 10);
    }
}
