//! Eight-bit images and the few operations compression needs on them.

use crate::compress::jbig2::Bitmap;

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
            _ => self
                .samples
                .chunks_exact(3)
                .map(|p| {
                    let [r, g, b] = [p[0], p[1], p[2]].map(u32::from);
                    ((r * 77 + g * 150 + b * 29 + 128) >> 8) as u8
                })
                .collect(),
        }
    }

    /// The darkest channel of every pixel: coloured ink stands out in it even
    /// when it is as light as the paper.
    pub(super) fn darkest_channel(&self) -> Plane {
        let values = match self.channels {
            1 => self.samples.clone(),
            _ => self
                .samples
                .chunks_exact(3)
                .map(|p| p[0].min(p[1]).min(p[2]))
                .collect(),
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
        let colorless = self.channels == 3
            && self.samples.chunks_exact(3).all(|p| {
                let max = p[0].max(p[1]).max(p[2]);
                max - p[0].min(p[1]).min(p[2]) <= NOISE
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

    /// Reduce the image with a Lanczos filter, which keeps edges crisp.
    pub(super) fn reduce(&self, width: usize, height: usize) -> Self {
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        let channels = self.channels;
        let columns = filter_weights(self.width, width);
        let rows = filter_weights(self.height, height);

        // Rows first: whole lines are added together, which vectorizes, and
        // the costlier column pass then runs on fewer lines.
        let stride = self.width * channels;
        let mut sums = vec![0i32; stride];
        let mut samples = Vec::with_capacity(width * height * channels);
        for (first, weights) in &rows {
            sums.fill(ROUNDING);
            for (line, &weight) in self.samples[first * stride..]
                .chunks_exact(stride)
                .zip(weights)
            {
                for (sum, &sample) in sums.iter_mut().zip(line) {
                    *sum += i32::from(sample) * weight;
                }
            }
            for sum in &mut sums {
                *sum = i32::from(to_sample(*sum));
            }
            for (first, weights) in &columns {
                for channel in 0..channels {
                    let sum: i32 = sums[first * channels + channel..]
                        .iter()
                        .step_by(channels)
                        .zip(weights)
                        .map(|(sample, weight)| sample * weight)
                        .sum();
                    samples.push(to_sample(sum + ROUNDING));
                }
            }
        }
        Self {
            width,
            height,
            channels,
            samples,
        }
    }
}

/// Fixed-point precision of the filter weights.
const PRECISION: u32 = 14;
const ROUNDING: i32 = 1 << (PRECISION - 1);

fn to_sample(sum: i32) -> u8 {
    (sum >> PRECISION).clamp(0, 255) as u8
}

/// For each target position, the first source position it draws from and the
/// weights of the following ones. Weights sum to one.
fn filter_weights(source: usize, target: usize) -> Vec<(usize, Vec<i32>)> {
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
            let mut weights: Vec<i32> = raw
                .iter()
                .map(|w| (w / total * f64::from(1 << PRECISION)).round() as i32)
                .collect();
            // Rounding must not darken a uniform area.
            let error = (1 << PRECISION) - weights.iter().sum::<i32>();
            let middle = weights.len() / 2;
            weights[middle] += error;
            (first, weights)
        })
        .collect()
}

/// One value per pixel, for intermediate computations.
#[derive(Debug, Clone)]
pub(super) struct Plane {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) values: Vec<u8>,
}

impl Plane {
    /// Average blocks of `step` × `step` pixels.
    pub(super) fn block_average(&self, step: usize) -> Self {
        let (width, height) = (self.width.div_ceil(step), self.height.div_ceil(step));
        let mut values = Vec::with_capacity(width * height);
        let mut sums = vec![0u32; width];
        for lines in self.values.chunks(self.width * step) {
            sums.fill(0);
            for line in lines.chunks_exact(self.width) {
                for (sum, block) in sums.iter_mut().zip(line.chunks(step)) {
                    *sum += block.iter().map(|&v| u32::from(v)).sum::<u32>();
                }
            }
            let block_rows = lines.len() / self.width;
            values.extend(sums.iter().enumerate().map(|(x, sum)| {
                let columns = step.min(self.width - x * step);
                (sum / (block_rows * columns) as u32) as u8
            }));
        }
        Self {
            width,
            height,
            values,
        }
    }

    /// Largest value of blocks of `step` × `step` pixels.
    pub(super) fn block_maximum(&self, step: usize) -> Self {
        let (width, height) = (self.width.div_ceil(step), self.height.div_ceil(step));
        let mut values = vec![0u8; width * height];
        for (y, line) in self.values.chunks_exact(self.width).enumerate() {
            let out = &mut values[y / step * width..][..width];
            for (largest, block) in out.iter_mut().zip(line.chunks(step)) {
                *largest = block.iter().copied().fold(*largest, u8::max);
            }
        }
        Self {
            width,
            height,
            values,
        }
    }

    /// Median of each 3 × 3 neighbourhood: removes specks.
    pub(super) fn median(&self) -> Self {
        let mut out = self.clone();
        for y in 0..self.height {
            for x in 0..self.width {
                let mut window = [0u8; 9];
                for (slot, value) in window.iter_mut().enumerate() {
                    let nx = (x + slot % 3).saturating_sub(1).min(self.width - 1);
                    let ny = (y + slot / 3).saturating_sub(1).min(self.height - 1);
                    *value = self.values[ny * self.width + nx];
                }
                window.sort_unstable();
                out.values[y * self.width + x] = window[4];
            }
        }
        out
    }

    /// Largest value within `radius` of each pixel, in a square window.
    pub(super) fn maximum(&self, radius: usize) -> Self {
        self.separable(|line, out| {
            for (x, value) in out.iter_mut().enumerate() {
                let window = &line[x.saturating_sub(radius)..(x + radius + 1).min(line.len())];
                *value = window.iter().copied().max().unwrap_or(0);
            }
        })
    }

    /// Mean of the pixels within `radius` of each pixel.
    pub(super) fn blur(&self, radius: usize) -> Self {
        self.separable(|line, out| {
            let mut sum: u32 = line.iter().take(radius).map(|&v| u32::from(v)).sum();
            for (x, value) in out.iter_mut().enumerate() {
                sum += line.get(x + radius).map_or(0, |&v| u32::from(v));
                if let Some(left) = x.checked_sub(radius + 1) {
                    sum -= u32::from(line[left]);
                }
                let count = (x + radius + 1).min(line.len()) - x.saturating_sub(radius);
                *value = ((sum + count as u32 / 2) / count as u32) as u8;
            }
        })
    }

    /// Apply a one-dimensional filter to the rows, then to the columns.
    fn separable(&self, filter: impl Fn(&[u8], &mut [u8])) -> Self {
        let pass = |plane: &Self| {
            let mut out = vec![0u8; plane.values.len()];
            let mut result = vec![0u8; plane.width];
            for (y, line) in plane.values.chunks_exact(plane.width).enumerate() {
                filter(line, &mut result);
                for (x, &value) in result.iter().enumerate() {
                    out[x * plane.height + y] = value;
                }
            }
            Self {
                width: plane.height,
                height: plane.width,
                values: out,
            }
        };
        pass(&pass(self))
    }
}

/// Bilinear reading of a small image stretched over a larger area, the way a
/// PDF viewer paints it.
pub(super) struct Stretched<'a> {
    samples: &'a [u8],
    width: usize,
    channels: usize,
    columns: Vec<(usize, usize, u32)>,
    rows: Vec<(usize, usize, u32)>,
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
                    (first, (first + 1).min(source - 1), (at % 256) as u32)
                })
                .collect()
        };
        Self {
            samples,
            width,
            channels,
            columns: axis(width, target.0),
            rows: axis(height, target.1),
        }
    }

    /// Write row `y` of the stretched image.
    pub(super) fn row(&self, y: usize, out: &mut [u8]) {
        let (top, bottom, wy) = self.rows[y];
        let stride = self.width * self.channels;
        let (top, bottom) = (
            &self.samples[top * stride..],
            &self.samples[bottom * stride..],
        );
        let pixels = out.chunks_exact_mut(self.channels);
        for (pixel, &(left, right, wx)) in pixels.zip(&self.columns) {
            for (channel, value) in pixel.iter_mut().enumerate() {
                let (left, right) = (
                    left * self.channels + channel,
                    right * self.channels + channel,
                );
                let mix =
                    |line: &[u8]| u32::from(line[left]) * (256 - wx) + u32::from(line[right]) * wx;
                *value = ((mix(top) * (256 - wy) + mix(bottom) * wy + (1 << 15)) >> 16) as u8;
            }
        }
    }
}

impl Bitmap {
    /// Remove isolated dots and fill isolated holes: scanner noise that costs
    /// a lot to code and shows nothing.
    pub(super) fn despeckled(&self) -> Self {
        let (width, height) = (self.width, self.height);
        let mut out = self.clone();
        for y in 0..height {
            for x in 0..width {
                let mut neighbours = 0;
                for ny in y.saturating_sub(1)..(y + 2).min(height) {
                    let line = &self.pixels[ny * width..][x.saturating_sub(1)..(x + 2).min(width)];
                    neighbours += line.iter().sum::<u8>();
                }
                let pixel = &mut out.pixels[y * width + x];
                neighbours -= *pixel;
                if *pixel == 1 && neighbours == 0 {
                    *pixel = 0;
                } else if *pixel == 0 && neighbours >= 7 {
                    *pixel = 1;
                }
            }
        }
        out
    }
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

    #[test]
    fn stretching_matches_reducing() {
        let small = gradient(200, 100).reduce(50, 25);
        let stretched = Stretched::new(&small.samples, (50, 25), 3, (200, 100));
        let mut row = vec![0; 600];
        stretched.row(50, &mut row);
        for x in 10..190 {
            assert!((i32::from(row[x * 3]) - x as i32).abs() <= 1, "{x}");
            assert!((i32::from(row[x * 3 + 1]) - 50).abs() <= 1);
        }
    }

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
