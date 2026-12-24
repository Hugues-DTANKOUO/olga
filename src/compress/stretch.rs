//! Enlarges small images the plain way a PDF viewer does.

use std::cell::RefCell;

/// Bilinear reading of a small image stretched over a larger area, the way a
/// PDF viewer paints it.
pub(super) struct Stretched<'a> {
    samples: &'a [u8],
    width: usize,
    channels: usize,
    runs: Vec<Run>,
    /// Weight of the second of the two, for every sample.
    weights: Vec<u16>,
    rows: Vec<(usize, usize, u16)>,
    /// The two rows of the small image last read, stretched in width only:
    /// the next row of the area most often needs the same two.
    wide: RefCell<[WideRow; 2]>,
}

/// Pixels of the area between the same two of the small image, given by their
/// first samples.
struct Run {
    start: usize,
    left: usize,
    right: usize,
}

#[derive(Default)]
struct WideRow {
    row: Option<usize>,
    /// Out of 65280 rather than 255.
    samples: Vec<u16>,
}

impl<'a> Stretched<'a> {
    pub(super) fn new(
        samples: &'a [u8],
        (width, height): (usize, usize),
        channels: usize,
        target: (usize, usize),
    ) -> Self {
        // Both neighbours and the weight of the second, out of 256.
        let axis = |source: usize, target: usize| {
            (0..target)
                .map(|i| {
                    let at = ((2 * i + 1) * source * 128 / target).saturating_sub(128);
                    let first = at / 256;
                    (first, (first + 1).min(source - 1), (at % 256) as u16)
                })
                .collect::<Vec<_>>()
        };
        let columns = axis(width, target.0);
        let mut runs: Vec<Run> = Vec::new();
        for (x, &(left, right, _)) in columns.iter().enumerate() {
            let run = Run {
                start: x * channels,
                left: left * channels,
                right: right * channels,
            };
            if runs.last().is_none_or(|last| last.left != run.left) {
                runs.push(run);
            }
        }
        let weights = columns
            .iter()
            .flat_map(|&(_, _, weight)| std::iter::repeat_n(weight, channels));
        Self {
            samples,
            width,
            channels,
            runs,
            weights: weights.collect(),
            rows: axis(height, target.1),
            wide: RefCell::default(),
        }
    }

    /// Write row `y` of the stretched image.
    pub(super) fn row(&self, y: usize, out: &mut [u8]) {
        self.with_wide_rows(y, |top, bottom, weight| {
            for ((out, &top), &bottom) in out.iter_mut().zip(top).zip(bottom) {
                *out = mix(top, bottom, weight);
            }
        });
    }

    /// Read the two rows of the small image around row `y`, and the weight of
    /// the second one.
    fn with_wide_rows(&self, y: usize, read: impl FnOnce(&[u16], &[u16], u16)) {
        let (top, bottom, weight) = self.rows[y];
        let mut wide = self.wide.borrow_mut();
        if wide[1].row == Some(top) {
            wide.swap(0, 1);
        }
        for (wide, row) in wide.iter_mut().zip([top, bottom]) {
            if wide.row != Some(row) {
                wide.row = Some(row);
                match self.channels {
                    1 => self.widen::<1, 8>(row, &mut wide.samples),
                    _ => self.widen::<3, 24>(row, &mut wide.samples),
                }
            }
        }
        read(&wide[0].samples, &wide[1].samples, weight);
    }

    /// Stretch a row in width, `TOGETHER` samples at a time: whole pixels.
    fn widen<const CHANNELS: usize, const TOGETHER: usize>(&self, row: usize, out: &mut Vec<u16>) {
        let stride = self.width * self.channels;
        let row = &self.samples[row * stride..][..stride];
        // What is made past the end of a run, the next one overwrites.
        let len = self.weights.len();
        out.resize(len, 0);
        let ends = self.runs[1..].iter().map(|run| run.start).chain([len]);
        for (run, end) in self.runs.iter().zip(ends) {
            let samples =
                |first: usize| std::array::from_fn(|i| u16::from(row[first + i % CHANNELS]));
            let (left, right) = (samples(run.left), samples(run.right));
            for start in (run.start..end).step_by(TOGETHER) {
                mix_in_width::<TOGETHER>(&left, &right, &self.weights[start..], &mut out[start..]);
            }
        }
    }
}

fn mix_in_width<const COUNT: usize>(
    left: &[u16; COUNT],
    right: &[u16; COUNT],
    weights: &[u16],
    out: &mut [u16],
) {
    if let (Some(weights), Some(out)) = (
        weights.first_chunk::<COUNT>(),
        out.first_chunk_mut::<COUNT>(),
    ) {
        for i in 0..COUNT {
            out[i] = left[i] * (256 - weights[i]) + right[i] * weights[i];
        }
    } else {
        for (i, (out, weight)) in out.iter_mut().zip(weights).enumerate() {
            *out = left[i] * (256 - weight) + right[i] * weight;
        }
    }
}

/// Mix two samples of [`WideRow`]s, `weight` being that of the second out of
/// 256.
fn mix(top: u16, bottom: u16, weight: u16) -> u8 {
    let sum = u32::from(top) * u32::from(256 - weight) + u32::from(bottom) * u32::from(weight);
    ((sum + (1 << 15)) >> 16) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretching_interpolates() {
        for (channels, from, to) in [
            (1, (31, 9), (155, 45)),
            (3, (13, 7), (130, 40)),
            (3, (5, 4), (7, 3)),
            (1, (40, 30), (11, 7)),
            (3, (1, 1), (9, 9)),
        ] {
            let samples: Vec<u8> = (0..from.0 * from.1 * channels)
                .map(|i| (i * 89 % 256) as u8)
                .collect();
            let stretched = Stretched::new(&samples, from, channels, to);
            // Position in the small image, out of 256, of the middle of a
            // pixel of the large one.
            let at = |i: usize, from: usize, to: usize| {
                ((2 * i + 1) * from * 128 / to).saturating_sub(128)
            };
            let mut row = vec![0; to.0 * channels];
            // In a disorder that needs both rows, one of them, or none again.
            for y in (0..to.1).chain((0..to.1).rev()) {
                stretched.row(y, &mut row);
                for i in 0..row.len() {
                    let (x, y) = (at(i / channels, from.0, to.0), at(y, from.1, to.1));
                    let sample = |x: usize, y: usize| {
                        let (x, y) = (x.min(from.0 - 1), y.min(from.1 - 1));
                        usize::from(samples[(y * from.0 + x) * channels + i % channels])
                    };
                    let line = |y: usize| {
                        sample(x / 256, y) * (256 - x % 256) + sample(x / 256 + 1, y) * (x % 256)
                    };
                    let sum = line(y / 256) * (256 - y % 256) + line(y / 256 + 1) * (y % 256);
                    let expected = ((sum + (1 << 15)) >> 16) as u8;
                    assert_eq!(row[i], expected, "{from:?} {to:?} {i}");
                }
            }
        }
    }
}
