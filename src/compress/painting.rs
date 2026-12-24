//! Paints a small image stretched over the page, the way a viewer paints it:
//! bilinear, between the two nearest samples in each direction.

use super::raster::Raster;

/// The two samples around position `at` of an image stretched from `source`
/// to `target` pixels, and the weight of the second one out of 256.
pub(super) fn position(at: usize, source: usize, target: usize) -> (usize, usize, u16) {
    let at = ((2 * at + 1) * source * 128 / target).saturating_sub(128);
    let first = at / 256;
    (first, (first + 1).min(source - 1), (at % 256) as u16)
}

/// The mean of a stretched image over each square cell of the page, without
/// painting it: a weighted mean of a few samples, with the same weights for a
/// whole line of cells.
pub(super) struct CellMeans<'a, const CHANNELS: usize> {
    pixels: &'a [[u8; CHANNELS]],
    width: usize,
    columns: Taps,
    rows: Taps,
    /// Samples mixed over the height of a line of cells.
    line: Vec<[u16; CHANNELS]>,
    /// Weights of the first tap of every cell, then of the second ones, and
    /// so on, for each channel.
    weights: Vec<[u16; CHANNELS]>,
    /// The samples that every cell draws from with one of its taps.
    drawn: Vec<[u16; CHANNELS]>,
    sums: Vec<[u32; CHANNELS]>,
}

impl<'a, const CHANNELS: usize> CellMeans<'a, CHANNELS> {
    /// Of an image stretched over `area`, in cells of `side` pixels.
    pub(super) fn new(small: &'a Raster, area: (usize, usize), side: usize) -> Self {
        let columns = Taps::new(small.width, area.0, side);
        let weights = (0..columns.count).flat_map(|tap| {
            let taps = columns.taps[tap..].iter().step_by(columns.count);
            taps.map(|&(_, weight)| [weight; CHANNELS])
        });
        let cells = area.0.div_ceil(side);
        Self {
            pixels: small.samples.as_chunks().0,
            width: small.width,
            weights: weights.collect(),
            drawn: vec![[0; CHANNELS]; cells],
            sums: vec![[0; CHANNELS]; cells],
            columns,
            rows: Taps::new(small.height, area.1, side),
            line: vec![[0; CHANNELS]; small.width],
        }
    }

    /// Get ready to read line `y` of cells.
    pub(super) fn line(&mut self, y: usize) {
        self.line.fill([0; CHANNELS]);
        for &(sample, weight) in self.rows.of_cell(y).iter().filter(|tap| tap.1 > 0) {
            let row = &self.pixels[sample as usize * self.width..][..self.width];
            let line = self.line.as_flattened_mut().iter_mut();
            for (sum, &sample) in line.zip(row.as_flattened()) {
                *sum += u16::from(sample) * weight;
            }
        }
    }

    /// The mean of a cell of the line, in sixteenths of a level.
    pub(super) fn cell(&self, x: usize) -> [i16; CHANNELS] {
        self.mean(self.columns.of_cell(x))
    }

    /// The means of all the cells of the line.
    pub(super) fn cells(&mut self, means: &mut [[i16; CHANNELS]]) {
        // One tap of all the cells after the other, which vectorizes.
        self.sums.fill([1 << 11; CHANNELS]);
        for tap in 0..self.columns.count {
            let taps = self.columns.taps[tap..].iter().step_by(self.columns.count);
            for (drawn, &(sample, _)) in self.drawn.iter_mut().zip(taps) {
                *drawn = self.line[sample as usize];
            }
            let weights = &self.weights[tap * self.drawn.len()..][..self.drawn.len()];
            let drawn = self.drawn.as_flattened().iter().zip(weights.as_flattened());
            for (sum, (&value, &weight)) in self.sums.as_flattened_mut().iter_mut().zip(drawn) {
                *sum += u32::from(value) * u32::from(weight);
            }
        }
        let sums = self.sums.as_flattened();
        for (mean, &sum) in means.as_flattened_mut().iter_mut().zip(sums) {
            *mean = (sum >> 12) as i16;
        }
    }

    #[inline(always)]
    fn mean(&self, taps: &[(u32, u16)]) -> [i16; CHANNELS] {
        let mut sums = [1u32 << 11; CHANNELS];
        for &(sample, weight) in taps {
            for (sum, &value) in sums.iter_mut().zip(&self.line[sample as usize]) {
                *sum += u32::from(value) * u32::from(weight);
            }
        }
        sums.map(|sum| (sum >> 12) as i16)
    }
}

/// The samples that each cell draws from in one direction, and their weights
/// out of 256.
struct Taps {
    /// How many each cell has.
    count: usize,
    taps: Vec<(u32, u16)>,
}

impl Taps {
    fn new(source: usize, target: usize, side: usize) -> Self {
        let cells = (0..target).step_by(side).map(|start| {
            let pixels = start..target.min(start + side);
            let first = position(start, source, target).0;
            let last = position(pixels.end - 1, source, target).1;
            (pixels, first, last)
        });
        let widest = cells.clone().map(|(_, first, last)| last - first + 1).max();
        let count = widest.unwrap_or(1);
        let mut taps = Vec::with_capacity(cells.len() * count);
        let mut totals = vec![0usize; count];
        for (pixels, first, last) in cells {
            let length = pixels.len();
            totals.fill(0);
            for (left, right, weight) in pixels.map(|pixel| position(pixel, source, target)) {
                totals[left - first] += 256 - usize::from(weight);
                totals[right - first] += usize::from(weight);
            }
            // Rounded so that they still sum to 256: a uniform area must stay
            // as it is.
            let (mut total, mut given) = (0, 0);
            taps.extend(totals.iter().enumerate().map(|(tap, share)| {
                total += share;
                let weight = (total + length / 2) / length - given;
                given += weight;
                ((first + tap).min(last) as u32, weight as u16)
            }));
        }
        Self { count, taps }
    }

    fn of_cell(&self, cell: usize) -> &[(u32, u16)] {
        &self.taps[cell * self.count..][..self.count]
    }
}

/// A stretched image, painted one pixel at a time.
pub(super) struct Painting<'a, const CHANNELS: usize> {
    pixels: &'a [[u8; CHANNELS]],
    width: usize,
    columns: Vec<(usize, usize, u16)>,
    rows: Vec<(usize, usize, u16)>,
}

impl<'a, const CHANNELS: usize> Painting<'a, CHANNELS> {
    /// Stretch an image over `area`.
    pub(super) fn new(small: &'a Raster, area: (usize, usize)) -> Self {
        let positions = |source: usize, target: usize| {
            (0..target).map(|at| position(at, source, target)).collect()
        };
        Self {
            pixels: small.samples.as_chunks().0,
            width: small.width,
            columns: positions(small.width, area.0),
            rows: positions(small.height, area.1),
        }
    }

    pub(super) fn pixel(&self, x: usize, y: usize) -> [i32; CHANNELS] {
        let (left, right, across) = self.columns[x];
        let (top, bottom, down) = self.rows[y];
        let (top, bottom) = (
            &self.pixels[top * self.width..],
            &self.pixels[bottom * self.width..],
        );
        let corners = [&top[left], &top[right], &bottom[left], &bottom[right]];
        let (across, down) = (i32::from(across), i32::from(down));
        std::array::from_fn(|channel| {
            let [a, b, c, d] = corners.map(|pixel| i32::from(pixel[channel]));
            let top = a * (256 - across) + b * across;
            let bottom = c * (256 - across) + d * across;
            (top * (256 - down) + bottom * down + (1 << 15)) >> 16
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_means_are_those_of_the_painted_pixels() {
        let small = Raster {
            width: 7,
            height: 5,
            channels: 3,
            samples: (0..105).map(|i| (i * 97 % 256) as u8).collect(),
        };
        for area in [(7, 5), (50, 31), (3, 2), (128, 9), (1, 1)] {
            let painting = Painting::<3>::new(&small, area);
            for side in [4, 6, 16] {
                let mut cells = CellMeans::<3>::new(&small, area, side);
                let mut means = vec![[0; 3]; area.0.div_ceil(side)];
                for y in 0..area.1.div_ceil(side) {
                    cells.line(y);
                    cells.cells(&mut means);
                    for (x, mean) in means.iter().enumerate() {
                        assert_eq!(*mean, cells.cell(x));
                        let rows = y * side..area.1.min((y + 1) * side);
                        let columns = x * side..area.0.min((x + 1) * side);
                        let count = (rows.len() * columns.len()) as f64;
                        for (channel, mean) in mean.iter().enumerate() {
                            let painted = rows.clone().flat_map(|y| {
                                let painting = &painting;
                                columns.clone().map(move |x| painting.pixel(x, y)[channel])
                            });
                            let expected = f64::from(painted.sum::<i32>()) / count;
                            let off = (f64::from(*mean) / 16.0 - expected).abs();
                            assert!(off < 1.5, "{area:?} {side} {x},{y}: off by {off}");
                        }
                    }
                }
            }
        }
    }
}
