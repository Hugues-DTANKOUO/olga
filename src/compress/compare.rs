//! Compares the layers of a page with its scan.

use std::ops::Range;

use super::bitmap::Bitmap;
use super::painting::{CellMeans, Painting};
use super::raster::Raster;
use super::rectangles::Zones;
use super::scan::{ScanCells, WHOLE};
use super::sums::{LARGEST_CELL, sum_cells};
use super::words::bits;

/// Cells on the side of a zone.
const ZONE: usize = 8;

/// What the layers paint, and how closely it must look like the scan.
pub(super) struct Painted<'a> {
    pub(super) paper: &'a Raster,
    pub(super) colors: &'a Raster,
    pub(super) ink: &'a Bitmap,
    /// Ink kept apart, and its colour.
    pub(super) apart: Option<(&'a Bitmap, &'a [u8])>,
    /// Difference of shade the ink may show, out of 255.
    pub(super) ink_tolerance: f64,
}

/// Paint the layers and compare them with the scan, cell by cell.
///
/// Where there is ink, its shape is exact and only its shade can be off, by
/// `ink_tolerance`. Where there is none, a difference may be something that
/// was not recognized as ink, and always gets the strictest tolerance.
pub(super) fn differing_zones(page: &Raster, scan: &ScanCells, painted: &Painted) -> Zones {
    match page.channels {
        1 => Comparison::<1>::new(page, scan, painted).zones(),
        _ => Comparison::<3>::new(page, scan, painted).zones(),
    }
}

/// The layers and the scan, a line of zones at a time.
struct Comparison<'a, const CHANNELS: usize> {
    page: &'a Raster,
    scan: &'a ScanCells,
    painted: &'a Painted<'a>,
    apart_color: [i32; CHANNELS],
    stretched: Painting<'a, CHANNELS>,
    colors: Painting<'a, CHANNELS>,
    /// Means of the paper in the cells of a line of zones.
    paper: Vec<[i16; CHANNELS]>,
}

/// Squared differences over the cells of a zone, in units of 1/256.
#[derive(Debug, Clone, Copy, Default)]
struct Differences {
    without_ink: u64,
    with_ink: u64,
    cells_with_ink: usize,
}

impl<'a, const CHANNELS: usize> Comparison<'a, CHANNELS> {
    fn new(page: &'a Raster, scan: &'a ScanCells, painted: &'a Painted) -> Self {
        let color = painted.apart.map_or(&[][..], |(_, color)| color);
        let area = (page.width, page.height);
        Self {
            page,
            scan,
            painted,
            stretched: Painting::new(painted.paper, area),
            colors: Painting::new(painted.colors, area),
            apart_color: std::array::from_fn(|channel| color.get(channel).map_or(0, |&c| c.into())),
            paper: vec![[0; CHANNELS]; scan.columns * ZONE],
        }
    }

    fn zones(mut self) -> Zones {
        let Self { page, scan, .. } = self;
        let size = scan.side * ZONE;
        let area = (page.width, page.height);
        let (columns, rows) = (page.width.div_ceil(size), page.height.div_ceil(size));
        let cell_rows = page.height.div_ceil(scan.side);
        let mut paper = CellMeans::<CHANNELS>::new(self.painted.paper, area, scan.side);
        let mut colors = CellMeans::<CHANNELS>::new(self.painted.colors, area, scan.side);
        let mut differ = Vec::with_capacity(columns * rows);
        let mut zones = vec![Differences::default(); columns];
        for row in 0..rows {
            zones.fill(Differences::default());
            for y in row * ZONE..cell_rows.min((row + 1) * ZONE) {
                let ink = &scan.ink[y * scan.columns..][..scan.columns];
                paper.line(y);
                paper.cells(&mut self.paper[y % ZONE * scan.columns..][..scan.columns]);
                if ink.iter().any(|&share| share > 0) {
                    colors.line(y);
                }
                self.add_line(y, &colors, &mut zones);
            }
            differ.extend((0..columns).map(|column| self.differs(column, row, &zones[column])));
        }
        Zones {
            size,
            columns,
            rows,
            differ,
        }
    }

    /// Add the differences in line `y` of cells. Where there is ink, this
    /// mixes its mean colour with that of the paper: a first estimate.
    fn add_line(&self, y: usize, colors: &CellMeans<CHANNELS>, zones: &mut [Differences]) {
        let scan = self.scan;
        let cells = y * scan.columns..(y + 1) * scan.columns;
        let (means, _) = scan.means.as_chunks::<CHANNELS>();
        let paper = self.paper[y % ZONE * scan.columns..].chunks(ZONE);
        let means = means[cells.clone()].chunks(ZONE);
        let inks = scan.ink[cells.clone()].chunks(ZONE);
        for (column, (((paper, means), inks), zone)) in
            paper.zip(means).zip(inks).zip(zones).enumerate()
        {
            let pairs = paper.as_flattened().iter().zip(means.as_flattened());
            zone.without_ink += u64::from(
                pairs
                    .map(|(&a, &b)| square(a.into(), b.into()))
                    .sum::<u32>(),
            );
            if inks.iter().all(|&share| share == 0) {
                continue;
            }
            for (i, &ink) in inks.iter().enumerate().filter(|(_, share)| **share > 0) {
                let x = column * ZONE + i;
                let apart = scan
                    .apart
                    .as_ref()
                    .map_or(0, |apart| apart[cells.start + x]);
                let color = colors.cell(x);
                zone.cells_with_ink += 1;
                for channel in 0..CHANNELS {
                    let (paper, mean) =
                        (i32::from(paper[i][channel]), i32::from(means[i][channel]));
                    let color = i32::from(color[channel]);
                    let added = (color - paper) * i32::from(ink - apart)
                        + (self.apart_color[channel] * 16 - paper) * i32::from(apart);
                    zone.without_ink -= u64::from(square(paper, mean));
                    let painted = paper + (added >> WHOLE.trailing_zeros());
                    zone.with_ink += u64::from(square(painted, mean));
                }
            }
        }
    }

    /// Whether a zone differs from the scan more than it may.
    fn differs(&self, column: usize, row: usize, zone: &Differences) -> bool {
        /// Root mean square difference a zone without ink may show, out of
        /// 255.
        const TOLERANCE: f64 = 7.0;
        /// Share of the contrast inside the cells that may be added to it:
        /// differences show less along the edges of letters than on blank
        /// paper. Photographs, which change slowly, get next to nothing from
        /// it.
        const MASKING: f64 = 0.3;
        /// How many times too high or too low the first estimate may be: on
        /// scanned pages it was never off by more than 1.6 near the limit.
        const UNSURE: f64 = 2.0;
        let size = self.scan.side * ZONE;
        let (x, y) = (column * size, row * size);
        let (right, bottom) = (
            self.page.width.min(x + size),
            self.page.height.min(y + size),
        );
        let cells = (right - x).div_ceil(self.scan.side) * (bottom - y).div_ceil(self.scan.side);
        let blank = cells - zone.cells_with_ink;
        let allowed = (zone.cells_with_ink as f64 * self.painted.ink_tolerance.powi(2)
            + blank as f64 * TOLERANCE.powi(2))
            * CHANNELS as f64;
        let without_ink = zone.without_ink as f64 / 256.0;
        let estimate = without_ink + zone.with_ink as f64 / 256.0;
        // What follows costs more, and few zones come near the limit.
        let sure = if zone.cells_with_ink == 0 {
            1.0
        } else {
            UNSURE
        };
        if estimate * sure <= allowed {
            return false;
        }
        let limit = allowed + MASKING * MASKING * self.contrast((x, y));
        if estimate * sure <= limit || estimate > limit * sure {
            return estimate > limit;
        }
        without_ink + self.differences_with_ink((x, y)) > limit
    }

    /// The squared differences in the cells with ink of the zone at (`x`,
    /// `y`), painting each pixel of ink.
    fn differences_with_ink(&self, (x, y): (usize, usize)) -> f64 {
        let Self { page, scan, .. } = self;
        let side = scan.side;
        let (means, _) = scan.means.as_chunks::<CHANNELS>();
        let mut differences = 0.0;
        for row in y / side..page.height.div_ceil(side).min(y / side + ZONE) {
            for column in x / side..scan.columns.min(x / side + ZONE) {
                let cell = row * scan.columns + column;
                if scan.ink[cell] == 0 {
                    continue;
                }
                let columns = column * side..page.width.min((column + 1) * side);
                let rows = row * side..page.height.min((row + 1) * side);
                let mut added = [0; CHANNELS];
                for y in rows.clone() {
                    let ink = bits(self.painted.ink.row(y), columns.clone());
                    let apart = self
                        .painted
                        .apart
                        .map_or(0, |(apart, _)| bits(apart.row(y), columns.clone()));
                    for (x, shift) in columns
                        .clone()
                        .rev()
                        .zip(0..)
                        .filter(|(_, shift)| ink >> shift & 1 == 1)
                    {
                        let color = if apart >> shift & 1 == 1 {
                            self.apart_color
                        } else {
                            self.colors.pixel(x, y)
                        };
                        for ((added, color), paper) in
                            added.iter_mut().zip(color).zip(self.stretched.pixel(x, y))
                        {
                            *added += color - paper;
                        }
                    }
                }
                let pixels = (columns.len() * rows.len()) as f64;
                let paper = self.paper[row % ZONE * scan.columns + column];
                for channel in 0..CHANNELS {
                    let paper = f64::from(paper[channel] - means[cell][channel]) / 16.0;
                    differences += (paper + f64::from(added[channel]) / pixels).powi(2);
                }
            }
        }
        differences
    }

    /// Sum of the variances inside the cells of the zone at (`x`, `y`).
    fn contrast(&self, (x, y): (usize, usize)) -> f64 {
        let (page, side) = (self.page, self.scan.side);
        let right = page.width.min(x + side * ZONE);
        // Only the last cell of the page may be narrower.
        let whole = x + (right - x) / side * side;
        (y..page.height.min(y + side * ZONE))
            .step_by(side)
            .flat_map(|y| [(y, x..whole), (y, whole..right)])
            .filter(|(_, columns)| !columns.is_empty())
            .map(|(y, columns)| {
                let width = side.min(columns.len());
                self.line_contrast(columns, y..page.height.min(y + side), width)
            })
            .sum()
    }

    /// The same for a line of cells of `width` pixels.
    fn line_contrast(&self, columns: Range<usize>, rows: Range<usize>, width: usize) -> f64 {
        let count = (width * rows.len()) as f64;
        let mut sums = [0u16; LARGEST_CELL * ZONE * 3];
        let sums = &mut sums[..columns.len() * CHANNELS];
        let mut squares = 0;
        for y in rows {
            let first = (y * self.page.width + columns.start) * CHANNELS;
            let samples = &self.page.samples[first..][..sums.len()];
            for (sum, &sample) in sums.iter_mut().zip(samples) {
                *sum += u16::from(sample);
            }
            squares += samples
                .iter()
                .map(|&s| u32::from(s) * u32::from(s))
                .sum::<u32>();
        }
        let mut cells = [[0u16; CHANNELS]; ZONE];
        sum_cells(sums.as_chunks().0, width, &mut cells);
        let cells = cells.as_flattened().iter();
        let squared_sums: u64 = cells.map(|&sum| u64::from(sum) * u64::from(sum)).sum();
        f64::from(squares) / count - squared_sums as f64 / (count * count)
    }
}

fn square(a: i32, b: i32) -> u32 {
    ((a - b) * (a - b)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The zones that differ, found by painting every pixel.
    fn painted_zones(page: &Raster, painted: &Painted, side: usize) -> Vec<bool> {
        let area = (page.width, page.height);
        let paper = Painting::<3>::new(painted.paper, area);
        let colors = Painting::<3>::new(painted.colors, area);
        let (ink, scan) = (painted.ink.to_pixels(), page.samples.as_chunks::<3>().0);
        let size = side * ZONE;
        let differs = |zone_x: usize, zone_y: usize| {
            let (mut differences, mut limit) = (0.0, 0.0);
            for y in (zone_y..page.height.min(zone_y + size)).step_by(side) {
                for x in (zone_x..page.width.min(zone_x + size)).step_by(side) {
                    let rows = y..page.height.min(y + side);
                    let columns = x..page.width.min(x + side);
                    let pixels = || {
                        let columns = columns.clone();
                        rows.clone()
                            .flat_map(move |y| columns.clone().map(move |x| (x, y)))
                    };
                    let at = |(x, y): (usize, usize)| y * page.width + x;
                    let count = pixels().count() as f64;
                    let inked = pixels().any(|pixel| ink[at(pixel)] == 1);
                    let tolerance = if inked { painted.ink_tolerance } else { 7.0 };
                    let sample = |channel: usize, pixel| f64::from(scan[at(pixel)][channel]);
                    for channel in 0..3 {
                        let (mut off, mut sum, mut squares) = (0.0, 0.0, 0.0);
                        for (x, y) in pixels() {
                            let layer = if ink[at((x, y))] == 1 {
                                &colors
                            } else {
                                &paper
                            };
                            let sample = sample(channel, (x, y));
                            off += f64::from(layer.pixel(x, y)[channel]) - sample;
                            sum += sample;
                            squares += sample * sample;
                        }
                        differences += (off / count).powi(2);
                        let variance = squares / count - (sum / count).powi(2);
                        limit += tolerance.powi(2) + 0.09 * variance;
                    }
                }
            }
            differences > limit
        };
        let rows = (0..page.height).step_by(size);
        rows.flat_map(|y| (0..page.width).step_by(size).map(move |x| (x, y)))
            .map(|(x, y)| differs(x, y))
            .collect()
    }

    #[test]
    fn zones_are_those_that_painting_every_pixel_finds() {
        let (width, height) = (395, 270);
        let small = |width: usize, height: usize, value: fn(usize) -> usize| Raster {
            width,
            height,
            channels: 3,
            samples: (0..width * height * 3).map(|i| value(i) as u8).collect(),
        };
        let paper = small(40, 27, |i| 215 + i * 7 % 31);
        let colors = small(20, 14, |i| 30 + i * 11 % 60);
        let ink: Vec<u8> = (0..width * height)
            .map(|i| u8::from(i / width % 40 < 25 && (i % width / 3 + i / width / 5) % 4 == 0))
            .collect();
        let ink = Bitmap::from_pixels(width, height, &ink);
        let painted = Painted {
            paper: &paper,
            colors: &colors,
            ink: &ink,
            apart: None,
            ink_tolerance: 9.0,
        };
        // A scan that looks like the layers on the left, and less and less
        // like them to the right.
        let area = (width, height);
        let layers = [
            Painting::<3>::new(&paper, area),
            Painting::new(&colors, area),
        ];
        let pixels = ink.to_pixels();
        let samples = (0..width * height).flat_map(|i| {
            let layer = &layers[usize::from(pixels[i])];
            let off = (i % width / 8) as i32;
            layer
                .pixel(i % width, i / width)
                .map(|s| (s - off).clamp(0, 255) as u8)
        });
        let page = Raster {
            width,
            height,
            channels: 3,
            samples: samples.collect(),
        };
        for dpi in [200.0, 300.0] {
            let scan = ScanCells::new(&page, dpi, &ink, None);
            let found = differing_zones(&page, &scan, &painted);
            let expected = painted_zones(&page, &painted, scan.side);
            assert!(expected.contains(&true) && expected.contains(&false));
            assert_eq!(found.differ, expected);
        }
    }
}
