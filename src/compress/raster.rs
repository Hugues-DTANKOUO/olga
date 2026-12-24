//! Eight-bit images and the few operations compression needs on them.

pub(super) use super::stretch::Stretched;
use super::windows::Windows;

/// An image with interleaved eight-bit samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Raster {
    pub(super) width: usize,
    pub(super) height: usize,
    /// 1 for gray, 3 for RGB.
    pub(super) channels: usize,
    pub(super) samples: Vec<u8>,
}

impl Raster {
    /// Lightness of every pixel (Rec. 601).
    pub(super) fn luma(&self) -> Vec<u8> {
        match self.channels {
            1 => self.samples.clone(),
            _ => {
                let (pixels, _) = self.samples.as_chunks::<3>();
                pixels.iter().map(lightness).collect()
            }
        }
    }

    /// The darkest channel of every pixel: coloured ink stands out in it even
    /// when it is as light as the paper.
    pub(super) fn darkest_channel(&self) -> Plane {
        let values = match self.channels {
            1 => self.samples.clone(),
            _ => {
                let (pixels, _) = self.samples.as_chunks::<3>();
                pixels.iter().map(|&[r, g, b]| r.min(g).min(b)).collect()
            }
        };
        Plane {
            width: self.width,
            height: self.height,
            values,
        }
    }

    /// The same image with one channel, if its colours are only scanner noise.
    pub(super) fn into_gray_if_colorless(self) -> Self {
        const NOISE: u8 = 6;
        // Many pixels at a time, which vectorizes.
        let (pixels, _) = self.samples.as_chunks::<3>();
        let colorless = self.channels == 3
            && pixels.chunks(256).all(|pixels| {
                let noise = |&[r, g, b]: &[u8; 3]| r.max(g).max(b) - r.min(g).min(b);
                pixels.iter().map(noise).fold(0, u8::max) <= NOISE
            });
        if !colorless {
            return self;
        }
        Self {
            samples: self.luma(),
            channels: 1,
            ..self
        }
    }

    pub(super) fn crop(&self, x: usize, y: usize, width: usize, height: usize) -> Self {
        let samples = (y..y + height)
            .flat_map(|row| {
                let start = (row * self.width + x) * self.channels;
                &self.samples[start..start + width * self.channels]
            })
            .copied()
            .collect();
        Self {
            width,
            height,
            channels: self.channels,
            samples,
        }
    }
}

/// One value per pixel, for intermediate computations.
#[derive(Debug, Clone)]
pub(super) struct Plane {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) values: Vec<u8>,
}

impl Plane {
    /// Average blocks of `step` × `step` pixels, up to 16.
    pub(super) fn block_average(&self, step: usize) -> Self {
        let last_block = (self.width - 1) / step * step;
        self.blocks(step, |lines, columns: &mut [u16], windows, out| {
            let rows = lines.len() / self.width;
            for line in lines.chunks_exact(self.width) {
                add(columns, line);
            }
            let sums = windows.of(columns, step, |a, b| a + b);
            let mean = Mean::rounded_down(rows * step);
            for (out, sums) in out.iter_mut().zip(sums.chunks(step)) {
                *out = mean.of_sum(sums[0]);
            }
            if let Some(out) = out.last_mut() {
                let mean = Mean::rounded_down(rows * (self.width - last_block));
                *out = mean.of_sum(sums[last_block]);
            }
        })
    }

    /// Largest value of blocks of `step` × `step` pixels.
    pub(super) fn block_maximum(&self, step: usize) -> Self {
        self.blocks(step, |lines, columns, windows, out| {
            for line in lines.chunks_exact(self.width) {
                keep_largest(columns, line);
            }
            let largest = windows.of(columns, step, u8::max);
            for (out, largest) in out.iter_mut().zip(largest.chunks(step)) {
                *out = largest[0];
            }
        })
    }

    /// Make one value of each block of `step` × `step` pixels. `row` makes a
    /// row of them from `step` lines, with a place to gather their columns.
    fn blocks<T: Copy + Default>(
        &self,
        step: usize,
        mut row: impl FnMut(&[u8], &mut [T], &mut Windows<T>, &mut [u8]),
    ) -> Self {
        let (width, height) = (self.width.div_ceil(step), self.height.div_ceil(step));
        let mut values = vec![0; width * height];
        // Zeros past the end complete the last block.
        let mut columns = vec![T::default(); self.width + step];
        let mut windows = Windows::default();
        let lines = self.values.chunks(self.width * step);
        for (lines, out) in lines.zip(values.chunks_exact_mut(width)) {
            columns.fill(T::default());
            row(lines, &mut columns, &mut windows, out);
        }
        Self {
            width,
            height,
            values,
        }
    }

    /// Median of each 3 × 3 neighbourhood: removes specks.
    pub(super) fn median(&self) -> Self {
        let width = self.width;
        let line = |y: usize| &self.values[y * width..][..width];
        // The smallest, middle and largest of the three values of each column.
        // The edges count twice, as if the image went on.
        let mut sorted_columns = [(); 3].map(|()| vec![0; width + 2]);
        let [lows, middles, highs] = &mut sorted_columns;
        let mut values = vec![0; self.values.len()];
        for (y, out) in values.chunks_exact_mut(width).enumerate() {
            let near = line(y.saturating_sub(1)).iter().zip(line(y));
            let near = near.zip(line((y + 1).min(self.height - 1)));
            let columns = lows[1..]
                .iter_mut()
                .zip(&mut middles[1..])
                .zip(&mut highs[1..]);
            for (((low, middle), high), ((&a, &b), &c)) in columns.zip(near) {
                [*low, *middle, *high] = sorted([a, b, c]);
            }
            for column in [&mut *lows, &mut *middles, &mut *highs] {
                column[0] = column[1];
                column[width + 1] = column[width];
            }
            let triples = three(lows).zip(three(middles)).zip(three(highs));
            for (out, ((lows, middles), highs)) in out.iter_mut().zip(triples) {
                *out = sorted([sorted(lows)[2], sorted(middles)[1], sorted(highs)[0]])[1];
            }
        }
        Self { values, ..*self }
    }

    /// Largest value within `radius` of each pixel, in a square window.
    pub(super) fn maximum(&self, radius: usize) -> Self {
        let width = self.width;
        let mut wide = self.values.clone();
        for (line, out) in self
            .values
            .chunks_exact(width)
            .zip(wide.chunks_exact_mut(width))
        {
            for shift in 1..=radius.min(width - 1) {
                keep_largest(&mut out[shift..], line);
                keep_largest(out, &line[shift..]);
            }
        }
        let mut values = wide.clone();
        for shift in 1..=radius.min(self.height - 1) {
            let shift = shift * width;
            keep_largest(&mut values[shift..], &wide);
            keep_largest(&mut values, &wide[shift..]);
        }
        Self { values, ..*self }
    }

    /// Mean of the pixels within `radius` of each pixel, up to 127.
    pub(super) fn blur(&self, radius: usize) -> Self {
        let width = self.width;
        let mut wide = Vec::with_capacity(self.values.len());
        let mut padded = vec![0; width + 2 * radius];
        let mut windows = Windows::default();
        for line in self.values.chunks_exact(width) {
            for (out, &value) in padded[radius..].iter_mut().zip(line) {
                *out = u16::from(value);
            }
            let sums = windows.of(&padded, 2 * radius + 1, |a, b| a + b);
            let mean = |x| Mean::within(radius, x, width);
            let left = radius.min(width);
            let right = width.saturating_sub(radius).max(left);
            let edge = |x| mean(x).of_sum(sums[x]);
            wide.extend((0..left).map(edge));
            if left < right {
                let mean = mean(left);
                wide.extend(sums[left..right].iter().map(|&sum| mean.of_sum(sum)));
            }
            wide.extend((right..width).map(edge));
        }

        let line = |y: usize| wide.get(y * width..(y + 1) * width);
        let mut sums = vec![0; width];
        for y in 0..radius.min(self.height) {
            add(&mut sums, line(y).unwrap_or_default());
        }
        let mut values = Vec::with_capacity(self.values.len());
        for y in 0..self.height {
            add(&mut sums, line(y + radius).unwrap_or_default());
            if let Some(top) = y.checked_sub(radius + 1).and_then(line) {
                for (sum, &value) in sums.iter_mut().zip(top) {
                    *sum -= u16::from(value);
                }
            }
            let mean = Mean::within(radius, y, self.height);
            values.extend(sums.iter().map(|&sum| mean.of_sum(sum)));
        }
        Self { values, ..*self }
    }
}

/// Lightness of a pixel (Rec. 601). Sixteen bits are just enough.
fn lightness(&[r, g, b]: &[u8; 3]) -> u8 {
    ((u16::from(r) * 77 + u16::from(g) * 150 + u16::from(b) * 29 + 128) >> 8) as u8
}

/// Every three consecutive values.
fn three(values: &[u8]) -> impl Iterator<Item = [u8; 3]> {
    let next = values[1..].iter().zip(&values[2..]);
    values.iter().zip(next).map(|(&a, (&b, &c))| [a, b, c])
}

fn sorted([a, b, c]: [u8; 3]) -> [u8; 3] {
    let (low, high) = (a.min(b), a.max(b));
    [low.min(c), low.max(high.min(c)), high.max(c)]
}

fn add(sums: &mut [u16], line: &[u8]) {
    for (sum, &value) in sums.iter_mut().zip(line) {
        *sum += u16::from(value);
    }
}

fn keep_largest(values: &mut [u8], others: &[u8]) {
    for (value, &other) in values.iter_mut().zip(others) {
        *value = (*value).max(other);
    }
}

/// Rounded mean of a fixed number of samples, by multiplication: a division
/// per pixel would take most of the time.
#[derive(Clone, Copy)]
struct Mean {
    half: u32,
    /// Exact for the sum of up to 256 samples.
    inverse: u32,
}

impl Mean {
    const PRECISION: u32 = 24;

    fn of(count: usize) -> Self {
        let count = count as u32;
        debug_assert!(count <= 256);
        Self {
            half: count / 2,
            inverse: (1u32 << Self::PRECISION).div_ceil(count),
        }
    }

    /// Without rounding to the nearest.
    fn rounded_down(count: usize) -> Self {
        Self {
            half: 0,
            ..Self::of(count)
        }
    }

    /// Mean of the samples within `radius` of one of a row of `len`.
    fn within(radius: usize, at: usize, len: usize) -> Self {
        Self::of((at + radius + 1).min(len) - at.saturating_sub(radius))
    }

    fn of_sum(self, sum: u16) -> u8 {
        (((u32::from(sum) + self.half) * self.inverse) >> Self::PRECISION) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_filters() {
        let mut plane = Plane {
            width: 7,
            height: 5,
            values: vec![100; 35],
        };
        plane.values[2 * 7 + 3] = 200;
        assert_eq!(plane.median().values, vec![100; 35]);
        let grown = plane.maximum(1);
        assert_eq!(grown.values.iter().filter(|&&v| v == 200).count(), 9);
        assert_eq!(grown.values[7 + 2], 200);
        assert_eq!(plane.blur(1).values[2 * 7 + 3], 111);
        assert_eq!(plane.blur(1).values[0], 100);
        let blocks = plane.block_average(3);
        assert_eq!((blocks.width, blocks.height), (3, 2));
        assert_eq!(blocks.values, [100, 111, 100, 100, 100, 100]);
    }

    /// What [`Plane`] does with whole rows at a time, pixel after pixel.
    #[test]
    fn plane_filters_match_their_definition() {
        for (width, height) in [(1, 1), (3, 70), (70, 3), (83, 41)] {
            let plane = Plane {
                width,
                height,
                values: (0..width * height).map(|i| (i * i % 251) as u8).collect(),
            };
            // The values around a pixel, without those outside of the plane.
            let near = |i: usize, radius: usize| {
                let (x, y) = (i % width, i / width);
                let rows = y.saturating_sub(radius)..(y + radius + 1).min(height);
                let row = x.saturating_sub(radius)..(x + radius + 1).min(width);
                rows.map(|y| plane.values[y * width..][row.clone()].to_vec())
                    .collect::<Vec<_>>()
            };
            let mean = |values: Vec<u8>| {
                let sum: usize = values.iter().map(|&v| usize::from(v)).sum();
                ((sum + values.len() / 2) / values.len()) as u8
            };
            for radius in [1, 3, 14] {
                let (blurred, largest) = (plane.blur(radius), plane.maximum(radius));
                for i in 0..width * height {
                    let near = near(i, radius);
                    assert_eq!(largest.values[i], *near.iter().flatten().max().unwrap());
                    // Rows first. The columns of the rows around are the same.
                    let rows = near.into_iter().map(mean).collect();
                    assert_eq!(blurred.values[i], mean(rows));
                }
            }
            let median = plane.median();
            for i in 0..width * height {
                let at = |x: usize, dx: usize, len: usize| (x + dx).saturating_sub(1).min(len - 1);
                let mut window: Vec<u8> = (0..9)
                    .map(|n| {
                        let (x, y) = (at(i % width, n % 3, width), at(i / width, n / 3, height));
                        plane.values[y * width + x]
                    })
                    .collect();
                window.sort_unstable();
                assert_eq!(median.values[i], window[4]);
            }
            for step in [1, 2, 5, 16] {
                let (average, largest) = (plane.block_average(step), plane.block_maximum(step));
                for i in 0..average.values.len() {
                    let (x, y) = (i % average.width * step, i / average.width * step);
                    let rows = plane.values.chunks(width).skip(y).take(step);
                    let block: Vec<u8> = rows
                        .flat_map(|r| r[x..].iter().take(step))
                        .copied()
                        .collect();
                    let sum: usize = block.iter().map(|&v| usize::from(v)).sum();
                    assert_eq!(usize::from(average.values[i]), sum / block.len());
                    assert_eq!(largest.values[i], *block.iter().max().unwrap());
                }
            }
        }
    }

    #[test]
    fn colorless_images_become_gray() {
        let mut gray = Raster {
            width: 2,
            height: 1,
            channels: 3,
            samples: vec![90, 92, 94, 10, 10, 10],
        };
        assert_eq!(gray.clone().into_gray_if_colorless().samples, [92, 10]);
        gray.samples[5] = 40;
        assert_eq!(gray.clone().into_gray_if_colorless(), gray);
    }
}
