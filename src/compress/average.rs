//! Shrinks the paper and the colours of the ink, each without the other.

use std::ops::Range;

use super::bitmap::Bitmap;
use super::holes::{List, fill_holes};
use super::layers::contrast_row;
use super::raster::{Plane, Raster};
use super::sums::{Cells, LARGEST_CELL, apart, mean_of, side_by_side, sum_rows};
use super::words::{bits, each_pixel};

/// The size of the page in cells, `scale` cells to a pixel.
fn grid(page: &Raster, scale: f64) -> (usize, usize) {
    let target = |size: usize| {
        ((size as f64 * scale).round() as usize).clamp(size.div_ceil(LARGEST_CELL), size)
    };
    (target(page.width), target(page.height))
}

/// Shrink the paper: the mean of the pixels that `near_ink` leaves out.
///
/// Where nothing is left, the colour is free: it continues its surroundings,
/// which costs nothing to code and leaves no halo.
pub(super) fn average_paper(page: &Raster, near_ink: &Bitmap, scale: f64) -> Raster {
    match page.channels {
        1 => paper_of::<1>(page, near_ink, scale),
        _ => paper_of::<3>(page, near_ink, scale),
    }
}

fn paper_of<const CHANNELS: usize>(page: &Raster, near_ink: &Bitmap, scale: f64) -> Raster {
    let (width, height) = grid(page, scale);
    let columns = Cells::shared(page.width, width);
    let rows = Cells::shared(page.height, height);
    let stride = page.width * CHANNELS;
    let mut samples = vec![0u8; width * height * CHANNELS];
    let mut sums = vec![0u16; stride];
    let mut totals = vec![0u16; width * CHANNELS];
    let mut near = NearInk::new(&columns);
    let column_of = columns.of_pixels();
    let mut holes = Vec::new();
    let lines = samples.chunks_exact_mut(width * CHANNELS);
    for (y, (line, rows)) in lines.zip(rows.ranges()).enumerate() {
        // First as if there were no ink: most cells have none nearby.
        let samples = &page.samples[rows.start * stride..rows.end * stride];
        sum_rows(samples, &mut sums);
        columns.sum::<CHANNELS>(&sums, &mut totals);
        columns.means::<CHANNELS>(&totals, rows.len(), line);

        near.look_at(near_ink, rows.clone());
        let (cells, _) = line.as_chunks_mut::<CHANNELS>();
        each_pixel(near.whole.iter().copied(), |x| {
            let column = column_of[x] as usize;
            cells[column] = [0; CHANNELS];
            holes.push((y * width + column) as u32);
        });
        let (pixels, _) = samples.as_chunks::<CHANNELS>();
        each_pixel(near.part.iter().copied(), |x| {
            let column = column_of[x] as usize;
            let columns = x..columns.edges[column + 1];
            let lines = pixels.chunks_exact(page.width).zip(rows.clone());
            let lines = lines.map(|(line, y)| {
                (
                    &line[columns.clone()],
                    bits(near_ink.row(y), columns.clone()),
                )
            });
            // The same sum each time, which the compiler unrolls for the
            // width of most cells.
            let (sums, count) = match columns.len() {
                3 => sum_outside(lines, 3),
                width => sum_outside(lines, width),
            };
            cells[column] = sums.map(mean_of(count));
        });
    }
    if holes.len() == width * height {
        samples.fill(u8::MAX);
    }
    fill_holes::<CHANNELS>(samples.as_chunks_mut().0, &holes, (width, height));
    Raster {
        width,
        height,
        channels: CHANNELS,
        samples,
    }
}

/// Add up the pixels of a few lines whose bit is 0 in the mask of the line,
/// and count them.
#[inline(always)]
fn sum_outside<'a, const CHANNELS: usize>(
    lines: impl Iterator<Item = (&'a [[u8; CHANNELS]], u64)>,
    width: usize,
) -> ([u16; CHANNELS], usize) {
    let (mut word, mut count) = (0, 0);
    for (line, mask) in lines {
        for (x, pixel) in line[..width].iter().enumerate() {
            let kept = !mask >> (width - 1 - x) & 1;
            count += kept;
            word += side_by_side(pixel) * kept;
        }
    }
    (apart(word), count as usize)
}

/// Sorts out the cells of a line that have ink near them, 64 pixels at a
/// time. Each is marked by its first pixel.
struct NearInk {
    /// First pixel of each cell, and the end of the last one.
    starts: Vec<u64>,
    /// Pixels of the widest cell, but for its first one.
    others: usize,
    /// Cells with ink near some of their pixels.
    part: Vec<u64>,
    /// Cells with ink near all of them.
    whole: Vec<u64>,
}

impl NearInk {
    fn new(columns: &Cells) -> Self {
        let words = columns.edges[columns.count()].div_ceil(64);
        let mut starts = vec![0; words];
        for &start in &columns.edges {
            if let Some(word) = starts.get_mut(start / 64) {
                *word |= 1 << (63 - start % 64);
            }
        }
        Self {
            starts,
            others: columns.widest() - 1,
            part: vec![0; words],
            whole: vec![0; words],
        }
    }

    fn look_at(&mut self, near_ink: &Bitmap, rows: Range<usize>) {
        // Pixels near ink in some row, and pixels away from it in some row.
        let (near, away) = (&mut self.part, &mut self.whole);
        near.fill(0);
        away.fill(0);
        for y in rows {
            for ((near, away), word) in near.iter_mut().zip(&mut *away).zip(near_ink.row(y)) {
                *near |= word;
                *away |= !word;
            }
        }
        for _ in 0..self.others {
            to_starts(near, &self.starts);
            to_starts(away, &self.starts);
        }
        for ((near, away), starts) in near.iter_mut().zip(away).zip(&self.starts) {
            (*near, *away) = (starts & *near & *away, starts & *near & !*away);
        }
    }
}

/// Spread each bit of a cell to the pixel before it.
fn to_starts(bits: &mut [u64], starts: &[u64]) {
    for i in 0..bits.len() {
        let next = bits.get(i + 1).map_or(0, |next| next & !starts[i + 1]);
        bits[i] |= (bits[i] & !starts[i]) << 1 | next >> 63;
    }
}

/// Shrink the colours of the ink, but where `apart` keeps them apart.
///
/// The heart of a stroke shows its colour, its edges are mixed with paper:
/// each pixel counts as much as its contrast says.
pub(super) fn average_ink(
    page: &Raster,
    contrast: &Plane,
    ink: &Bitmap,
    apart: Option<&Bitmap>,
    scale: f64,
) -> Raster {
    match page.channels {
        1 => ink_of::<1>(page, contrast, ink, apart, scale),
        _ => ink_of::<3>(page, contrast, ink, apart, scale),
    }
}

fn ink_of<const CHANNELS: usize>(
    page: &Raster,
    contrast: &Plane,
    ink: &Bitmap,
    apart: Option<&Bitmap>,
    scale: f64,
) -> Raster {
    let weights: [u64; 256] = std::array::from_fn(|contrast| {
        let contrast = contrast as u64;
        (contrast * contrast * contrast / (255 * 255)).max(1)
    });
    let (width, height) = grid(page, scale);
    let columns = Cells::shared(page.width, width).of_pixels();
    let rows = Cells::shared(page.height, height);
    let mut samples = vec![0u8; width * height * CHANNELS];
    let mut holes = List::of_at_most(width * height);
    let mut inked = List::of_at_most(width);
    // For each cell, the weighted sums of its samples and of its weights,
    // two to a word.
    let mut totals = vec![[0u64; 2]; width];
    let lines = samples.chunks_exact_mut(width * CHANNELS);
    let (pixels, _) = page.samples.as_chunks::<CHANNELS>();
    for (y, (line, rows)) in lines.zip(rows.ranges()).enumerate() {
        totals.fill([0; 2]);
        for y in rows {
            let pixels = &pixels[y * page.width..][..page.width];
            let contrast = contrast_row(contrast, y);
            let apart = apart.map(|apart| apart.row(y));
            for (i, &word) in ink.row(y).iter().enumerate() {
                let mut word = word & !apart.map_or(0, |apart| apart[i]);
                while word != 0 {
                    let x = i * 64 + 63 - word.trailing_zeros() as usize;
                    word &= word - 1;
                    let weight = weights[usize::from(contrast[x])];
                    let pixel = &pixels[x];
                    let sample = |channel| pixel.get(channel).map_or(0, |&s| u64::from(s));
                    let total = &mut totals[columns[x] as usize];
                    total[0] += (sample(0) | sample(1) << 32) * weight;
                    total[1] += (sample(2) | 1 << 32) * weight;
                }
            }
        }
        inked.clear();
        for (column, total) in totals.iter().enumerate() {
            let is_hole = total[1] >> 32 == 0;
            holes.push_if(is_hole, y * width + column);
            inked.push_if(!is_hole, column);
        }
        let (cells, _) = line.as_chunks_mut::<CHANNELS>();
        for &column in inked.items() {
            let [first, second] = totals[column as usize];
            let sums = [first as u32, (first >> 32) as u32, second as u32];
            let weight = (second >> 32) as u32;
            cells[column as usize] =
                std::array::from_fn(|channel| ((sums[channel] + weight / 2) / weight) as u8);
        }
    }
    fill_holes::<CHANNELS>(samples.as_chunks_mut().0, holes.items(), (width, height));
    Raster {
        width,
        height,
        channels: CHANNELS,
        samples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page full of noise, and ink all over it: single pixels, blocks that
    /// hide whole cells, and blank areas.
    fn noisy(width: usize, height: usize, channels: usize) -> (Raster, Bitmap) {
        let mut noise = 1u32;
        let mut draw = || {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            noise >> 24
        };
        let ink: Vec<u8> = (0..width * height)
            .map(|i| match (i % width / 20 + i / width / 20) % 3 {
                0 => 0,
                1 => 1,
                _ => u8::from(draw() < 90),
            })
            .collect();
        let samples = (0..width * height * channels).map(|_| draw() as u8);
        let page = Raster {
            width,
            height,
            channels,
            samples: samples.collect(),
        };
        (page, Bitmap::from_pixels(width, height, &ink))
    }

    /// Compare an average with the one worked out pixel by pixel. Cells
    /// without any weight may have any colour.
    fn check(small: &Raster, page: &Raster, weight: impl Fn(usize) -> u64) {
        let cell = |at: usize, size: usize, cells: usize| at * cells / size;
        let mut sums = vec![0; small.samples.len()];
        let mut weights = vec![0; small.samples.len()];
        for (i, &sample) in page.samples.iter().enumerate() {
            let (pixel, channel) = (i / page.channels, i % page.channels);
            let x = cell(pixel % page.width, page.width, small.width);
            let y = cell(pixel / page.width, page.height, small.height);
            let to = (y * small.width + x) * page.channels + channel;
            sums[to] += u64::from(sample) * weight(pixel);
            weights[to] += weight(pixel);
        }
        for ((&sample, sum), weight) in small.samples.iter().zip(sums).zip(weights) {
            if let Some(mean) = (sum + weight / 2).checked_div(weight) {
                assert_eq!(u64::from(sample), mean);
            }
        }
    }

    #[test]
    fn averages_leave_out_what_they_must() {
        for (width, height) in [(1, 1), (5, 90), (64, 64), (131, 77), (200, 3)] {
            for channels in [1, 3] {
                let (page, ink) = noisy(width, height, channels);
                let pixels = ink.to_pixels();
                let contrast = Plane {
                    width,
                    height,
                    values: page.samples.iter().step_by(channels).copied().collect(),
                };
                let (_, apart) = noisy(height, width, channels);
                let apart = Bitmap::from_pixels(width, height, &apart.to_pixels());
                let kept_apart = apart.to_pixels();
                for scale in [1.0, 0.7, 1.0 / 3.0, 0.21, 0.0] {
                    let paper = average_paper(&page, &ink, scale);
                    check(&paper, &page, |i| 1 - u64::from(pixels[i]));
                    let colors = average_ink(&page, &contrast, &ink, Some(&apart), scale);
                    check(&colors, &page, |i| {
                        let weight = u64::from(contrast.values[i]).pow(3) / (255 * 255);
                        weight.max(1) * u64::from(pixels[i] & (1 - kept_apart[i]))
                    });
                }
            }
        }
    }

    #[test]
    fn a_page_of_ink_leaves_white_paper() {
        let (page, _) = noisy(40, 30, 3);
        let ink = Bitmap::from_pixels(40, 30, &[1; 1200]);
        let paper = average_paper(&page, &ink, 0.25);
        assert!(paper.samples.iter().all(|&sample| sample == 255));
    }
}
