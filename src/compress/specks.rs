//! Takes the grain of the paper out of the ink.

use std::ops::Range;

use super::bitmap::Bitmap;
use super::raster::Plane;

/// Take out of the ink the specks that are both tiny and pale, such as the
/// grain of a tinted box: they cost a lot to code. Dots, commas and accents
/// are as dark as the text around them, and stay.
///
/// What is taken out belongs to the paper from then on, so it still shows.
pub(super) fn leave_faint_specks(ink: &mut Bitmap, contrast: &Plane, dpi: f64) {
    const FAINT: u8 = 70;
    // A dot of 0.6 mm.
    let tiny = (dpi * dpi / 1900.0) as u32;
    let Shapes { runs, sizes } = Shapes::of(ink);
    // Only tiny shapes are worth a look at the page.
    let mut faint: Vec<bool> = sizes.iter().map(|&size| size <= tiny).collect();
    let mut shapes = runs.iter();
    for y in 0..ink.height() {
        for (run, &shape) in ink.runs(y).zip(&mut shapes) {
            let faint = &mut faint[shape as usize];
            if *faint {
                let row = &contrast.values[y * contrast.width..];
                *faint = row[run].iter().all(|&contrast| contrast < FAINT);
            }
        }
    }
    let mut shapes = runs.iter();
    let mut specks = Vec::new();
    for y in 0..ink.height() {
        let runs = ink.runs(y).zip(&mut shapes);
        specks.extend(runs.filter(|&(_, &shape)| faint[shape as usize]));
        for (speck, _) in specks.drain(..) {
            ink.clear(y, speck);
        }
    }
}

/// The shapes of the ink: pixels that touch by a side or a corner.
struct Shapes {
    /// The shape of each run of ink, in reading order.
    runs: Vec<u32>,
    /// Number of pixels of each shape.
    sizes: Vec<u32>,
}

impl Shapes {
    fn of(ink: &Bitmap) -> Self {
        let mut runs = Vec::new();
        // Parts of a shape often meet only further down. Each part then
        // points to an older one, and the oldest to itself.
        let mut parts: Vec<u32> = Vec::new();
        let mut sizes: Vec<u32> = Vec::new();
        let mut above: Vec<(Range<usize>, u32)> = Vec::new();
        let mut row = Vec::new();
        for y in 0..ink.height() {
            row.clear();
            let mut next = 0;
            for run in ink.runs(y) {
                let mut shape = None;
                while let Some((other, part)) = above.get(next) {
                    if other.start > run.end {
                        break;
                    }
                    if other.end >= run.start {
                        shape = Some(match shape {
                            Some(shape) => join(&mut parts, shape, *part),
                            None => oldest(&mut parts, *part),
                        });
                    }
                    if other.end > run.end {
                        // It may touch the next run too.
                        break;
                    }
                    next += 1;
                }
                let shape = shape.unwrap_or_else(|| {
                    parts.push(parts.len() as u32);
                    sizes.push(0);
                    parts.len() as u32 - 1
                });
                sizes[shape as usize] += run.len() as u32;
                runs.push(shape);
                row.push((run, shape));
            }
            std::mem::swap(&mut above, &mut row);
        }
        // Older parts come first, so each finds its shape in one step.
        for part in 0..parts.len() {
            let shape = parts[parts[part] as usize];
            parts[part] = shape;
            if shape as usize != part {
                sizes[shape as usize] += std::mem::take(&mut sizes[part]);
            }
        }
        for run in &mut runs {
            *run = parts[*run as usize];
        }
        Self { runs, sizes }
    }
}

/// The oldest part of the same shape. Shortens the way for the next search.
fn oldest(parts: &mut [u32], mut part: u32) -> u32 {
    while parts[part as usize] != part {
        let older = parts[parts[part as usize] as usize];
        parts[part as usize] = older;
        part = older;
    }
    part
}

/// Make one shape of two, given the oldest part of the first.
fn join(parts: &mut [u32], shape: u32, part: u32) -> u32 {
    let other = oldest(parts, part);
    let (older, newer) = (shape.min(other), shape.max(other));
    parts[newer as usize] = older;
    older
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leave(ink: &[u8], contrast: &[u8], width: usize, dpi: f64) -> Vec<u8> {
        let height = ink.len() / width;
        let mut ink = Bitmap::from_pixels(width, height, ink);
        let contrast = Plane {
            width,
            height,
            values: contrast.to_vec(),
        };
        leave_faint_specks(&mut ink, &contrast, dpi);
        ink.to_pixels()
    }

    #[test]
    fn a_shape_is_judged_as_a_whole() {
        // `o` is pale ink, `#` dark ink. Dark pixels save what they touch by
        // a side, by a corner or further down; the other shapes are left out.
        let before = [
            "oo...oo..o...o..o",
            "oo.......o.o.o..#",
            "...oo....o.o.o...",
            ".....#...ooooo.o.",
            "..o......o...o.o.",
            "..o..oo..#...o...",
        ];
        let after = [
            ".........o...o..o",
            ".........o.o.o..#",
            "...oo....o.o.o...",
            ".....#...ooooo...",
            ".........o...o...",
            ".........#...o...",
        ];
        let pixels = |drawing: [&str; 6], pale: u8, dark: u8| -> Vec<u8> {
            let value = |pixel| match pixel {
                b'o' => pale,
                b'#' => dark,
                _ => 0,
            };
            drawing
                .iter()
                .flat_map(|row| row.bytes().map(value))
                .collect()
        };
        let left = leave(&pixels(before, 1, 1), &pixels(before, 69, 70), 17, 200.0);
        assert_eq!(left, pixels(after, 1, 1));
    }

    #[test]
    fn a_pale_shape_that_is_not_tiny_stays() {
        // At 200 dpi, 21 pixels are tiny.
        let mut ink = vec![0; 80 * 3];
        ink[50..71].fill(1);
        ink[160..182].fill(1);
        let left = leave(&ink, &[50; 80 * 3], 80, 200.0);
        ink[50..71].fill(0);
        assert_eq!(left, ink);
    }

    /// The same, pixel by pixel.
    fn flood(ink: &[u8], contrast: &[u8], width: usize, tiny: usize) -> Vec<u8> {
        let mut left = ink.to_vec();
        let mut seen = vec![false; ink.len()];
        for start in 0..ink.len() {
            if ink[start] == 0 || seen[start] {
                continue;
            }
            seen[start] = true;
            let mut shape = vec![start];
            let mut next = 0;
            while let Some(&pixel) = shape.get(next) {
                next += 1;
                for near in 0..ink.len() {
                    let touches = (near % width).abs_diff(pixel % width) <= 1
                        && (near / width).abs_diff(pixel / width) <= 1;
                    if touches && ink[near] == 1 && !seen[near] {
                        seen[near] = true;
                        shape.push(near);
                    }
                }
            }
            if shape.len() <= tiny && shape.iter().all(|&pixel| contrast[pixel] < 70) {
                shape.iter().for_each(|&pixel| left[pixel] = 0);
            }
        }
        left
    }

    #[test]
    fn shapes_of_any_form_are_followed() {
        let mut noise = 1u32;
        let mut draw = |limit: u32| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (noise >> 16) % limit
        };
        for (width, height) in [(1, 1), (1, 30), (30, 1), (64, 6), (65, 9), (131, 7)] {
            for percent in [0, 15, 30, 40, 50, 70, 100] {
                let ink: Vec<u8> = (0..width * height)
                    .map(|_| u8::from(draw(100) < percent))
                    .collect();
                let contrast: Vec<u8> = ink.iter().map(|_| draw(74) as u8).collect();
                assert_eq!(
                    leave(&ink, &contrast, width, 200.0),
                    flood(&ink, &contrast, width, 21),
                    "{width}x{height}, {percent} %"
                );
            }
        }
    }
}
