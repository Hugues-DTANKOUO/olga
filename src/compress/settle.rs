//! Settles the pixels a scan leaves undecided, so that the ink costs less.
//!
//! The edge of a letter falls inside pixels, which come out gray: whether each
//! is ink or paper hangs on the noise of the scanner, and noise is what costs
//! the most to code. Those pixels go to the side that makes the edge smooth,
//! unless the scan is clear enough about them.
//!
//! What this guarantees, whatever the page:
//! - a pixel whose contrast is further than half the limit from the limit
//!   between ink and paper never changes;
//! - no shape and no hole appears, disappears, splits or merges: a pixel only
//!   changes when that leaves the topology of the page as it was;
//! - only pixels that had ink on one side and paper on another change, and the
//!   end of a thin line never recedes by more than one.

use super::bitmap::Bitmap;
use super::ink::Limits;
use super::raster::Plane;
use super::surroundings::{List, Sides, Views};

/// Settle the undecided pixels of the ink found in a page.
///
/// Once, in reading order, each pixel seeing what became of those before it:
/// doing it again would gain ten times less.
pub(super) fn settle(ink: &mut Bitmap, contrast: &Plane, limits: &Limits) {
    let (width, height) = (ink.width(), ink.height());
    let words = width.div_ceil(64);
    let mut views = Views::new(ink);
    // As they are now, and as they were scanned.
    let mut now = Sides::new(ink);
    let mut scanned = Sides::new(ink);
    let mut found = vec![0; words];
    let mut list = List::new(words);
    for y in 0..height {
        views.move_down(ink, y + 2);
        now.move_down(ink, y + 1);
        scanned.move_down(ink, y + 1);
        now.find_sticking_out(&mut found);
        let contrast = &contrast.values[y * width..][..width];
        let (limits, step) = (limits.row(y), limits.step);
        let row = ink.row_mut(y);
        for &x in list.fill(&found) {
            let limit = limits[x as usize / step];
            let x = x as usize;
            let near_change = || now.around(x) != scanned.around(x);
            if must_change(&views.around(x), contrast[x], limit, near_change) {
                let (word, bit) = (x / 64, 1 << (63 - x % 64));
                row[word] ^= bit;
                now.flip(word, bit);
                views.flip(x);
            }
        }
    }
}

/// Whether what surrounds a pixel and the scan pull it to the other side, and
/// it is free to go there. `rows` are five pixels of the five rows around it,
/// and `near_change` tells whether it touches a pixel that changed.
#[inline(always)]
fn must_change(
    rows: &[usize; 5],
    contrast: u8,
    limit: u8,
    near_change: impl FnOnce() -> bool,
) -> bool {
    /// How much the scan weighs. When it is as clear as an undecided pixel can
    /// be, it is worth one side of the pixel.
    const SCAN: i32 = 2 * SIDE;
    let &[above2, above, row, below, below2] = rows;
    let limit = i32::from(limit);
    let distance = i32::from(contrast) - limit;
    let sides = row >> 2 & 2 | row >> 1 & 1;
    let around = i32::from(PULL[(above2 << 5 | above) & 0x3FF])
        + i32::from(PULL[(below2 << 5 | below) & 0x3FF])
        + [-2 * SIDE, 0, 0, 2 * SIDE][sides];
    let pull = around * limit + SCAN * distance;
    let value = row >> 2 & 1;
    let other_side = if value == 1 { pull < 0 } else { pull > 0 };
    let pixels = value << 8 | (above >> 1 & 7) << 5 | sides << 3 | below >> 1 & 7;
    // Without shortcuts: the processor would guess them wrong.
    if !(other_side & (2 * distance.abs() <= limit)) {
        return false;
    }
    match FREE[pixels] {
        Free::Yes => true,
        Free::No => false,
        Free::AwayFromChanges => !near_change(),
    }
}

/// Whether a pixel can change without any shape or hole appearing,
/// disappearing, splitting or merging.
#[derive(Clone, Copy)]
enum Free {
    Yes,
    No,
    /// It is the end of something thin. Were it to follow another that
    /// changed, a thin line could vanish from one end to the other.
    AwayFromChanges,
}

/// Weight of a pixel that shares a side with the current one.
const SIDE: i32 = 5;

/// Pull of two rows above or below a pixel, the farther one in the high bits,
/// five pixels of each. The least probable outlines are those that turn
/// sharply, and these weights come close to what coding them costs: a side
/// weighs 5, a corner 2, and a pixel a knight's move away -1. Ink counts for as
/// much as paper, the other way.
const PULL: [i8; 1024] = {
    let mut pull = [0; 1024];
    let mut rows = 0;
    while rows < 1024 {
        const fn ink(rows: usize, bit: u32) -> i32 {
            (rows >> bit & 1) as i32 * 2 - 1
        }
        let side = ink(rows, 2) * SIDE;
        let corners = (ink(rows, 1) + ink(rows, 3)) * 2;
        let knights = ink(rows, 0) + ink(rows, 4) + ink(rows, 6) + ink(rows, 8);
        pull[rows] = (side + corners - knights) as i8;
        rows += 1;
    }
    pull
};

/// Whether a pixel is free, by its value in the highest bit and by the eight
/// pixels around it: the three above, those on its left and right, the three
/// below.
///
/// Free pixels are called simple in digital topology: going around one, one
/// meets a single stretch of ink and a single one of paper, where ink may touch
/// by a corner and paper by a side only.
const FREE: [Free; 512] = {
    /// The bits of the ring in the order one meets them, from the right.
    const AROUND: [u32; 8] = [3, 5, 6, 7, 4, 2, 1, 0];
    let mut free = [Free::No; 512];
    let mut pixels = 0;
    while pixels < 512usize {
        let ring = pixels & 0xFF;
        let ink = ring.count_ones();
        let alike = if pixels >> 8 == 1 { ink } else { 8 - ink };
        let mut stretches = 0;
        let mut side = 0;
        while side < 8 {
            // Where a stretch of paper ends.
            let paper = ring >> AROUND[side] & 1 == 0;
            let corner = ring >> AROUND[side + 1] & 1 == 0;
            let next_side = ring >> AROUND[(side + 2) % 8] & 1 == 0;
            if paper && !(corner && next_side) {
                stretches += 1;
            }
            side += 2;
        }
        free[pixels] = match (stretches, alike) {
            (1, 3..) => Free::Yes,
            (1, _) => Free::AwayFromChanges,
            _ => Free::No,
        };
        pixels += 1;
    }
    free
};

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 211;
    const HEIGHT: usize = 120;

    struct Page {
        contrast: Plane,
        limits: Limits,
        scanned: Bitmap,
        settled: Bitmap,
    }

    /// Settle a page of the given contrasts, in which limits vary.
    fn page(contrast: impl Fn(usize, usize) -> u8) -> Page {
        let step = 5;
        let across = WIDTH.div_ceil(step);
        let limits = Limits {
            step,
            across,
            values: (0..across * HEIGHT.div_ceil(step))
                .map(|i| 60 + (i * 7 % 30) as u8)
                .collect(),
            grain: Vec::new(),
        };
        let values: Vec<u8> = (0..WIDTH * HEIGHT)
            .map(|i| contrast(i % WIDTH, i / WIDTH))
            .collect();
        let ink: Vec<u8> = (0..WIDTH * HEIGHT)
            .map(|i| u8::from(values[i] > limits.row(i / WIDTH)[i % WIDTH / step]))
            .collect();
        let contrast = Plane {
            width: WIDTH,
            height: HEIGHT,
            values,
        };
        let scanned = Bitmap::from_pixels(WIDTH, HEIGHT, &ink);
        let mut settled = scanned.clone();
        settle(&mut settled, &contrast, &limits);
        Page {
            contrast,
            limits,
            scanned,
            settled,
        }
    }

    fn noise(x: usize, y: usize) -> usize {
        let mut z = (x as u64) << 32 ^ y as u64;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ z >> 31) as usize >> 8
    }

    /// Slanted strokes and rings, blurred and noisy as a scanner makes them.
    fn drawing(x: usize, y: usize) -> u8 {
        let (u, v) = ((x % 40) as f64 - 20.0, (y % 40) as f64 - 20.0);
        let ring = 3.0 - (u.hypot(v) - 12.0).abs();
        let stroke = 2.0 - (u * 0.3 + v).abs();
        let inside = (ring.max(stroke) * 50.0 + 75.0).clamp(0.0, 180.0);
        (inside + (noise(x, y) % 41) as f64) as u8
    }

    /// Every contrast around the limits, whatever its neighbours.
    fn chaos(x: usize, y: usize) -> u8 {
        40 + (noise(x, y) % 80) as u8
    }

    /// Number of regions of the given value: ink touches by its corners,
    /// paper does not, and goes around the page.
    fn regions(bitmap: &Bitmap, value: u8) -> usize {
        let (width, height) = (WIDTH + 2, HEIGHT + 2);
        let pixels = bitmap.to_pixels();
        let mut left = vec![0; width * height];
        for y in 0..HEIGHT {
            left[(y + 1) * width + 1..][..WIDTH].copy_from_slice(&pixels[y * WIDTH..][..WIDTH]);
        }
        let mut count = 0;
        for start in 0..left.len() {
            let mut next = vec![start];
            count += usize::from(left[start] == value);
            while let Some(at) = next.pop() {
                if left[at] != value {
                    continue;
                }
                left[at] = 2;
                let (x, y) = ((at % width) as isize, (at / width) as isize);
                for (dx, dy) in (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx, dy))) {
                    let inside = (0..width as isize).contains(&(x + dx))
                        && (0..height as isize).contains(&(y + dy));
                    if inside && (value == 1 || dx == 0 || dy == 0) {
                        next.push(((y + dy) * width as isize + x + dx) as usize);
                    }
                }
            }
        }
        count
    }

    fn pixel(pixels: &[u8], x: isize, y: isize) -> i32 {
        let inside = (0..WIDTH as isize).contains(&x) && (0..HEIGHT as isize).contains(&y);
        if inside {
            i32::from(pixels[y as usize * WIDTH + x as usize])
        } else {
            0
        }
    }

    #[test]
    fn no_shape_or_hole_appears_or_disappears() {
        for page in [page(drawing), page(chaos)] {
            assert!(page.scanned != page.settled);
            for value in [0, 1] {
                assert_eq!(regions(&page.scanned, value), regions(&page.settled, value));
            }
        }
    }

    #[test]
    fn only_undecided_pixels_of_an_outline_change() {
        for page in [page(drawing), page(chaos)] {
            let (before, after) = (page.scanned.to_pixels(), page.settled.to_pixels());
            for i in (0..before.len()).filter(|&i| before[i] != after[i]) {
                let (x, y) = (i % WIDTH, i / WIDTH);
                let limit = i32::from(page.limits.row(y)[x / page.limits.step]);
                let distance = i32::from(page.contrast.values[i]) - limit;
                assert!(2 * distance.abs() <= limit, "{x} {y}");
                let (x, y) = (x as isize, y as isize);
                let beside = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)];
                let other = 1 - i32::from(before[i]);
                assert!(beside.iter().any(|&(x, y)| pixel(&before, x, y) == other));
            }
        }
    }

    /// The same rule, one pixel at a time and without any trick.
    #[test]
    fn every_pixel_follows_the_rule() {
        for page in [page(drawing), page(chaos)] {
            let scanned = page.scanned.to_pixels();
            let mut pixels = scanned.clone();
            // What sticks out is known before the row starts to change.
            for y in 0..HEIGHT as isize {
                let start = pixels.clone();
                for x in 0..WIDTH as isize {
                    let i = y as usize * WIDTH + x as usize;
                    let sum = |pixels: &[u8], places: &[(isize, isize)]| {
                        let ink = places.iter().map(|&(dx, dy)| pixel(pixels, x + dx, y + dy));
                        ink.sum::<i32>()
                    };
                    let sides = [(-1, 0), (1, 0), (0, -1), (0, 1)];
                    let corners = [(-1, -1), (1, -1), (-1, 1), (1, 1)];
                    let knights = [
                        (-2, -1),
                        (2, -1),
                        (-2, 1),
                        (2, 1),
                        (-1, -2),
                        (1, -2),
                        (-1, 2),
                        (1, 2),
                    ];
                    let ink = i32::from(pixels[i]);
                    let same = |sum: i32| if ink == 1 { sum } else { 4 - sum };
                    if same(sum(&start, &sides)) > 2 || same(sum(&scanned, &sides)) == 4 {
                        continue;
                    }
                    let limit = i32::from(page.limits.row(y as usize)[x as usize / 5]);
                    let distance = i32::from(page.contrast.values[i]) - limit;
                    let pull = (5 * (sum(&pixels, &sides) - 2) + 2 * (sum(&pixels, &corners) - 2)
                        - (sum(&pixels, &knights) - 4))
                        * limit
                        + 5 * distance;
                    let ring = [
                        (1, 0),
                        (1, -1),
                        (0, -1),
                        (-1, -1),
                        (-1, 0),
                        (-1, 1),
                        (0, 1),
                        (1, 1),
                    ];
                    let paper = |k: usize| 1 - sum(&pixels, &ring[k % 8..][..1]);
                    let stretches: i32 = [0, 2, 4, 6]
                        .map(|k| paper(k) - paper(k) * paper(k + 1) * paper(k + 2))
                        .iter()
                        .sum();
                    let wanted = if pull > 0 {
                        1
                    } else if pull < 0 {
                        0
                    } else {
                        ink
                    };
                    let alike = (0..8).filter(|&k| 1 - paper(k) == ink).count();
                    let changed =
                        |k: usize| sum(&pixels, &ring[k..][..1]) != sum(&scanned, &ring[k..][..1]);
                    let may = alike >= 3 || !(0..8).any(changed);
                    if 2 * distance.abs() <= limit && stretches == 1 && may {
                        pixels[i] = wanted as u8;
                    }
                }
            }
            assert!(pixels == page.settled.to_pixels());
        }
    }

    #[test]
    fn a_thin_line_loses_one_pixel_at_each_end_at_most() {
        // So pale that every pixel of it is undecided.
        let steep = |x: usize, y: usize| if x == y + 20 && y % 60 > 9 { 91 } else { 40 };
        let flat = |x: usize, y: usize| if y == x / 2 + 5 && x % 90 > 9 { 91 } else { 40 };
        for page in [page(steep), page(flat)] {
            let lines = regions(&page.scanned, 1);
            assert_eq!(regions(&page.settled, 1), lines);
            assert!(page.settled.count() + 2 * lines >= page.scanned.count());
        }
    }

    #[test]
    fn a_settled_page_costs_less() {
        let page = page(drawing);
        let size = |bitmap| super::super::jbig2::encode(bitmap).len();
        assert!(size(&page.settled) * 10 < size(&page.scanned) * 9);
    }
}
