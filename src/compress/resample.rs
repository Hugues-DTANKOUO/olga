//! Reduces images with a filter that keeps edges crisp.

use std::ops::Range;

use super::raster::Raster;
use super::shorten::{Shorter, batch};

impl Raster {
    /// Reduce the image with a Lanczos filter, which keeps edges crisp.
    pub(super) fn reduce(&self, width: usize, height: usize) -> Self {
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        let samples = match self.channels {
            _ if width == 0 || height == 0 => Vec::new(),
            1 => reduced::<1>(self, width, height),
            _ => reduced::<3>(self, width, height),
        };
        Self {
            width,
            height,
            channels: self.channels,
            samples,
        }
    }
}

/// Rows whose width is reduced at once: the same sample of all of them fits in
/// one register.
const TOGETHER: usize = 4;

/// The same sample of [`TOGETHER`] rows.
type Samples = [i16; TOGETHER];

/// Most of a page is bare paper, where many neighbours are exactly the same.
/// Their weighted mean is their value: only the rest is computed.
fn reduced<const CHANNELS: usize>(image: &Raster, width: usize, height: usize) -> Vec<u8> {
    let mut rows = filter_weights(image.height, height);
    even_out(&mut rows, image.height);
    let stride = image.width * CHANNELS;
    let target = width * CHANNELS;
    let mut samples = vec![0; target * height];
    // Rows first: the costlier pass over the columns then has fewer to do.
    let mut shorter = Shorter::new(&image.samples, stride);
    let mut narrower = Narrower::<CHANNELS>::new(image.width, width);
    let batch = batch(&rows);
    let mut lines = vec![0; stride * batch.min(height.next_multiple_of(TOGETHER))];
    for (rows, out) in rows.chunks(batch).zip(samples.chunks_mut(target * batch)) {
        shorter.rows(rows, &mut lines);
        let lines = lines.chunks_exact(stride * TOGETHER);
        for (lines, out) in lines.zip(out.chunks_mut(target * TOGETHER)) {
            narrower.rows(lines, out);
        }
    }
    samples
}

/// Reduces the width of [`TOGETHER`] rows at once.
struct Narrower<const CHANNELS: usize> {
    /// First pixel and weights of every pixel of the result, as many for all.
    columns: Vec<(usize, Vec<i16>)>,
    taps: usize,
    /// Pixels of the image for one of the result, rounded up.
    scale: usize,
    /// See [`note_edges`].
    edges: Vec<u64>,
    wide: Vec<[Samples; CHANNELS]>,
    narrow: Vec<[[u8; TOGETHER]; CHANNELS]>,
}

/// Samples compared at once to find runs of identical pixels.
const WORD: usize = 8;

impl<const CHANNELS: usize> Narrower<CHANNELS> {
    fn new(source: usize, target: usize) -> Self {
        let mut columns = filter_weights(source, target);
        let taps = even_out(&mut columns, source);
        Self {
            columns,
            taps,
            scale: source.div_ceil(target),
            edges: vec![0; ((source - 1) * CHANNELS).div_ceil(WORD)],
            wide: vec![[[0; TOGETHER]; CHANNELS]; source],
            narrow: vec![[[0; TOGETHER]; CHANNELS]; target],
        }
    }

    fn rows(&mut self, lines: &[u8], out: &mut [u8]) {
        let width = self.wide.len();
        let stride = width * CHANNELS;
        let mut edges = std::mem::take(&mut self.edges);
        note_edges(lines, stride, CHANNELS, &mut edges);
        // Ends of the runs of identical pixels, and where the next ones start.
        let pixel = |sample: usize| sample / CHANNELS + 1;
        let ends = edges.iter().enumerate().filter(|(_, edge)| **edge != 0);
        let ends = ends.map(|(word, _)| (pixel(word * WORD), pixel((word + 1) * WORD)));
        let mut done = 0;
        let mut run = 0;
        for (end, next) in ends.chain([(width, width)]) {
            // Long enough for a pixel of the result to draw from nothing else.
            if end >= run + self.taps + self.scale {
                let before = |x: usize| self.columns.partition_point(|(first, _)| *first < x);
                let (from, to) = (before(run), before(end + 1 - self.taps));
                self.mix(lines, done..from);
                let pixel = std::array::from_fn(|channel| {
                    std::array::from_fn(|lane| lines[lane * stride + run * CHANNELS + channel])
                });
                self.narrow[from..to].fill(pixel);
                done = to;
            }
            run = next;
        }
        self.edges = edges;
        self.mix(lines, done..self.columns.len());
        separate(self.narrow.as_flattened(), out);
    }

    /// Weigh and add the pixels that make some of those of the result.
    fn mix(&mut self, lines: &[u8], range: Range<usize>) {
        let columns = &self.columns[range.clone()];
        let (Some((first, _)), Some((last, _))) = (columns.first(), columns.last()) else {
            return;
        };
        let needed = *first..last + self.taps;
        interleave(
            lines,
            self.wide.len(),
            needed.clone(),
            &mut self.wide[needed],
        );
        let out = &mut self.narrow[range];
        match self.taps {
            9 => mix_pixels::<CHANNELS, 9>(&self.wide, columns, out),
            11 => mix_pixels::<CHANNELS, 11>(&self.wide, columns, out),
            13 => mix_pixels::<CHANNELS, 13>(&self.wide, columns, out),
            15 => mix_pixels::<CHANNELS, 15>(&self.wide, columns, out),
            17 => mix_pixels::<CHANNELS, 17>(&self.wide, columns, out),
            _ => {
                for (out, (first, weights)) in out.iter_mut().zip(columns) {
                    *out = add_pixels(&self.wide[*first..], weights);
                }
            }
        }
    }
}

/// For every [`WORD`] samples, whether some differ from those of the pixel
/// before them, in any of the [`TOGETHER`] lines: 0 if they do not.
fn note_edges(lines: &[u8], stride: usize, channels: usize, edges: &mut [u64]) {
    let line = |lane: usize| {
        let line = &lines[lane * stride..][..stride];
        let word = |bytes: &[u8; WORD]| u64::from_ne_bytes(*bytes);
        let after = line[channels..].as_chunks::<WORD>().0.iter();
        let pairs = line.as_chunks::<WORD>().0.iter().zip(after);
        pairs.map(move |(before, after)| word(before) ^ word(after))
    };
    // The last samples may be too few to be worth a look.
    if let Some(last) = edges.last_mut() {
        *last = 1;
    }
    let lines = line(0).zip(line(1)).zip(line(2)).zip(line(3));
    for (edge, (((a, b), c), d)) in edges.iter_mut().zip(lines) {
        *edge = a | b | c | d;
    }
}

/// Put the same samples of [`TOGETHER`] lines side by side.
fn interleave<const CHANNELS: usize>(
    lines: &[u8],
    width: usize,
    pixels: Range<usize>,
    out: &mut [[Samples; CHANNELS]],
) {
    let line = |lane: usize| {
        &lines[(lane * width + pixels.start) * CHANNELS..(lane * width + pixels.end) * CHANNELS]
    };
    let samples = line(0).iter().zip(line(1)).zip(line(2)).zip(line(3));
    for (out, (((&a, &b), &c), &d)) in out.as_flattened_mut().iter_mut().zip(samples) {
        *out = [i16::from(a), i16::from(b), i16::from(c), i16::from(d)];
    }
}

/// The opposite of [`interleave`]. `lines` may have room for fewer lines.
fn separate(samples: &[[u8; TOGETHER]], lines: &mut [u8]) {
    let width = samples.len();
    if lines.len() < width * TOGETHER {
        for (lane, line) in lines.chunks_exact_mut(width).enumerate() {
            for (out, samples) in line.iter_mut().zip(samples) {
                *out = samples[lane];
            }
        }
        return;
    }
    let (a, rest) = lines.split_at_mut(width);
    let (b, rest) = rest.split_at_mut(width);
    let (c, d) = rest.split_at_mut(width);
    for ((((samples, a), b), c), d) in samples.iter().zip(a).zip(b).zip(c).zip(d) {
        *a = samples[0];
        *b = samples[1];
        *c = samples[2];
        *d = samples[3];
    }
}

/// [`add_pixels`] for many pixels, with a number of weights known to the
/// compiler, which then keeps the sums in registers.
fn mix_pixels<const CHANNELS: usize, const TAPS: usize>(
    pixels: &[[Samples; CHANNELS]],
    columns: &[(usize, Vec<i16>)],
    out: &mut [[[u8; TOGETHER]; CHANNELS]],
) {
    for (out, (first, weights)) in out.iter_mut().zip(columns) {
        let pixels = pixels[*first..].first_chunk::<TAPS>();
        let (Some(pixels), Some(weights)) = (pixels, weights.first_chunk::<TAPS>()) else {
            return;
        };
        // Loops this plain are what the compiler turns into one instruction
        // for the samples of four rows.
        let mut sums = [[0; TOGETHER]; CHANNELS];
        for channel in 0..CHANNELS {
            for lane in 0..TOGETHER {
                let mut sum = ROUNDING;
                for tap in 0..TAPS {
                    sum += product(pixels[tap][channel][lane], weights[tap]);
                }
                sums[channel][lane] = sum;
            }
        }
        for channel in 0..CHANNELS {
            for lane in 0..TOGETHER {
                out[channel][lane] = to_sample(sums[channel][lane]);
            }
        }
    }
}

/// Weigh and add neighbouring pixels.
fn add_pixels<const CHANNELS: usize>(
    pixels: &[[Samples; CHANNELS]],
    weights: &[i16],
) -> [[u8; TOGETHER]; CHANNELS] {
    std::array::from_fn(|channel| {
        std::array::from_fn(|lane| {
            let samples = pixels.iter().map(|pixel| pixel[channel][lane]);
            let products = samples
                .zip(weights)
                .map(|(sample, &weight)| product(sample, weight));
            to_sample(ROUNDING + products.sum::<i32>())
        })
    })
}

/// Fixed-point precision of the filter weights.
const PRECISION: u32 = 14;
pub(super) const ROUNDING: i32 = 1 << (PRECISION - 1);

pub(super) fn to_sample(sum: i32) -> u8 {
    (sum >> PRECISION).clamp(0, 255) as u8
}

pub(super) fn product(sample: impl Into<i16>, weight: i16) -> i32 {
    i32::from(sample.into()) * i32::from(weight)
}

/// For each target position, the first source position it draws from and the
/// weights of the following ones. Weights sum to one.
fn filter_weights(source: usize, target: usize) -> Vec<(usize, Vec<i16>)> {
    const LOBES: f64 = 3.0;
    let scale = source as f64 / target as f64;
    // An enlargement interpolates; a reduction averages over wider ground.
    let stretch = scale.max(1.0);
    let sinc = |x: f64| {
        let x = x * std::f64::consts::PI;
        if x == 0.0 { 1.0 } else { x.sin() / x }
    };
    (0..target)
        .map(|position| {
            let center = (position as f64 + 0.5) * scale - 0.5;
            let radius = LOBES * stretch;
            let first = (center - radius).ceil().max(0.0) as usize;
            let last = ((center + radius).floor() as usize).min(source - 1);
            let raw: Vec<f64> = (first..=last)
                .map(|i| {
                    let x = (i as f64 - center) / stretch;
                    sinc(x) * sinc(x / LOBES)
                })
                .collect();
            let total: f64 = raw.iter().sum();
            // Well below 2, the largest weight sixteen bits can hold.
            let mut weights: Vec<i16> = raw
                .iter()
                .map(|w| (w / total * f64::from(1 << PRECISION)).round() as i16)
                .collect();
            // Rounding must not darken a uniform area.
            let sum: i32 = weights.iter().map(|&w| i32::from(w)).sum();
            let middle = weights.len() / 2;
            weights[middle] += ((1 << PRECISION) - sum) as i16;
            (first, weights)
        })
        .collect()
}

/// Give all the positions as many weights, by adding zeros, and return how
/// many: one of the numbers for which there is a function made to measure,
/// unless the image is too small or the reduction too strong.
fn even_out(filters: &mut [(usize, Vec<i16>)], source: usize) -> usize {
    const MADE_TO_MEASURE: [usize; 5] = [9, 11, 13, 15, 17];
    let lengths = filters.iter().map(|(_, weights)| weights.len());
    let longest = lengths.max().unwrap_or_default();
    let taps = MADE_TO_MEASURE
        .into_iter()
        .find(|taps| (longest..=source).contains(taps))
        .unwrap_or(longest);
    for (first, weights) in filters {
        let before = (*first + taps).saturating_sub(source);
        *first -= before;
        weights.splice(0..0, std::iter::repeat_n(0, before));
        weights.resize(taps, 0);
    }
    taps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: usize, height: usize) -> Raster {
        Raster {
            width,
            height,
            channels: 3,
            samples: (0..height)
                .flat_map(|y| (0..width).flat_map(move |x| [x as u8, y as u8, 128]))
                .collect(),
        }
    }

    #[test]
    fn reducing_keeps_uniform_areas_and_gradients() {
        let flat = Raster {
            width: 301,
            height: 203,
            channels: 1,
            samples: vec![201; 301 * 203],
        };
        let small = flat.reduce(97, 55);
        assert_eq!(small.samples, vec![201; 97 * 55]);

        let small = gradient(200, 100).reduce(100, 50);
        let middle = &small.samples[(25 * 100 + 50) * 3..][..3];
        assert_eq!(middle, [101, 51, 128]);
    }

    /// Weigh and add every sample, rows first.
    fn plainly_reduced(image: &Raster, width: usize, height: usize) -> Vec<u8> {
        let stride = image.width * image.channels;
        let mix = |samples: &[u8], at: usize, step: usize, weights: &[i16]| {
            let samples = (0..).map(|i| i32::from(samples[at + i * step]));
            let products = samples.zip(weights).map(|(s, &w)| s * i32::from(w));
            to_sample(ROUNDING + products.sum::<i32>())
        };
        let mut out = Vec::new();
        for (first, weights) in filter_weights(image.height, height) {
            let row: Vec<u8> = (0..stride)
                .map(|x| mix(&image.samples, first * stride + x, stride, &weights))
                .collect();
            for (first, weights) in filter_weights(image.width, width) {
                let channels = first * image.channels..(first + 1) * image.channels;
                out.extend(channels.map(|x| mix(&row, x, image.channels, &weights)));
            }
        }
        out
    }

    /// Bare paper, columns, rows and noise side by side.
    fn page(width: usize, height: usize, channels: usize) -> Raster {
        let sample = |i: usize| {
            let (x, y) = (i / channels % width, i / channels / width);
            match (x / 60 % 4, y / 40 % 3) {
                (0, _) | (_, 0) => 240,
                (1, _) => x * 37 % 251,
                (2, _) => y * 41 % 251,
                _ => (i * i) >> 3 & 255,
            }
        };
        Raster {
            width,
            height,
            channels,
            samples: (0..width * height * channels)
                .map(|i| sample(i) as u8)
                .collect(),
        }
    }

    #[test]
    fn skipping_bare_paper_changes_nothing() {
        for (channels, from, to) in [
            (3, (301, 203), (200, 135)),
            (1, (301, 203), (140, 95)),
            (3, (244, 131), (90, 47)),
            (1, (517, 230), (516, 229)),
            // Every row of the result draws from many, or from all.
            (3, (250, 700), (9, 23)),
            (1, (250, 700), (3, 1)),
            // Tiny images, and enlargements.
            (3, (1, 1), (5, 6)),
            (1, (7, 2), (3, 5)),
            (3, (2, 90), (1, 61)),
            (1, (130, 90), (171, 122)),
        ] {
            let page = page(from.0, from.1, channels);
            let small = page.reduce(to.0, to.1);
            let same = small.samples == plainly_reduced(&page, to.0, to.1);
            assert!(same, "{channels} {from:?} {to:?}");
        }
    }
}
