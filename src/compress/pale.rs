//! Finds the pale ink that dark ink outshines.
//!
//! The limit between ink and paper follows the strongest ink nearby. Among
//! lines of black text it is above all that a pale stamp or a pencil mark
//! shows, and each letter that comes near would interrupt their strokes.

use super::bitmap::Bitmap;
use super::ink::{FAINTEST_INK, Limits, ink_above};
use super::layers::scaled;
use super::raster::Plane;

/// Ink this contrasted outshines pale ink.
const DARK: u8 = 140;

/// Add the pale strokes to the `ink` found so far, which stays as it is.
pub(super) fn add_pale_ink(ink: &mut Bitmap, contrast: &Plane, limits: &Limits, dpi: f64) {
    // Dark ink and its soft edges, never sharper than two pixels.
    let reach = scaled(2.0, dpi).max(2);
    let dark = limits.replaced(|_| DARK);
    let near_dark = ink_above(contrast, &dark).dilated(reach);
    let grain = calmest_grain(limits);
    let Some(nearby) = near_pale_ink(contrast, limits, &grain, &near_dark, dpi) else {
        return;
    };
    // Look for ink again, as if the dark one were not there.
    let mut rest = contrast.clone();
    for (y, row) in rest.values.chunks_exact_mut(contrast.width).enumerate() {
        for run in near_dark.runs(y) {
            row[run].fill(0);
        }
    }
    let peaks = rest.block_maximum(limits.step);
    let mut lower = Limits::new(&peaks, limits.step, grain);
    let limits = limits.values.iter().zip(&nearby.values);
    for (lower, (&limit, &nearby)) in lower.values.iter_mut().zip(limits) {
        if *lower >= limit || nearby == 0 {
            *lower = u8::MAX;
        }
    }
    let mut pale = ink_above(&rest, &lower).despeckled();
    // Strokes go on between the letters they meet.
    let all = ink_above(contrast, &lower);
    for _ in 0..3 * reach {
        pale = pale.dilated(1);
        for y in 0..ink.height() {
            for (pale, all) in pale.row_mut(y).iter_mut().zip(all.row(y)) {
                *pale &= all;
            }
        }
    }
    for y in 0..ink.height() {
        for (ink, pale) in ink.row_mut(y).iter_mut().zip(pale.row(y)) {
            *ink |= pale;
        }
    }
}

/// The grain of the paper, looked for further away: among lines of text, the
/// soft edges of the letters pass for grain.
fn calmest_grain(limits: &Limits) -> Vec<u8> {
    /// Blocks to look at on each side.
    const NEARBY: usize = 8;
    let calm = Plane {
        width: limits.across,
        height: limits.grain.len() / limits.across,
        values: limits.grain.iter().map(|grain| !grain).collect(),
    };
    let calm = calm.maximum(NEARBY);
    calm.values.iter().map(|calm| !calm).collect()
}

/// Find the blocks close to pale ink. `None` when a page has next to none.
///
/// The thin parts of black letters are pale too: a pale stroke is wide enough
/// to fill half of a block, away from anything dark.
fn near_pale_ink(
    contrast: &Plane,
    limits: &Limits,
    grain: &[u8],
    near_dark: &Bitmap,
    dpi: f64,
) -> Option<Plane> {
    /// Blocks around a pale one in which its stroke may go on.
    const NEARBY: usize = 48;
    /// The few letters of a blurred text that come out pale are scattered.
    /// Around pale ink, this share of the blocks is pale too, out of 255.
    const TOGETHER: usize = 6;
    const SHARE: u8 = 20;
    let Limits { step, across, .. } = *limits;
    // Ink exceeds its limit.
    let faintest = limits.replaced(|i| FAINTEST_INK.max(grain[i]) - 1);
    let inked = ink_above(contrast, &faintest);
    let mut blocks = Plane {
        width: across,
        height: grain.len() / across,
        values: vec![0; grain.len()],
    };
    let mut counts = vec![0; across];
    for (row, blocks) in blocks.values.chunks_exact_mut(across).enumerate() {
        counts.fill(0);
        for y in row * step..((row + 1) * step).min(contrast.height) {
            let inked = inked.row(y).iter().zip(near_dark.row(y));
            for (i, (inked, near_dark)) in inked.enumerate() {
                let mut pale = inked & !near_dark;
                while pale != 0 {
                    let x = pale.leading_zeros() as usize;
                    counts[(i * 64 + x) / step] += 1;
                    pale ^= 1 << (63 - x);
                }
            }
        }
        for (block, count) in blocks.iter_mut().zip(&counts) {
            *block = if count * 2 > step * step { u8::MAX } else { 0 };
        }
    }
    let mut dense = blocks.blur(TOGETHER);
    let mut found = 0;
    for (dense, block) in dense.values.iter_mut().zip(&blocks.values) {
        *dense = u8::from(*dense >= SHARE) & block;
        found += usize::from(*dense);
    }
    // A stroke of one centimetre, one third of a millimetre wide.
    let least = dpi * dpi / 190.0;
    ((found * step * step) as f64 > least).then(|| dense.maximum(NEARBY))
}

#[cfg(test)]
mod tests {
    use super::super::ink::find_ink;
    use super::*;

    const WIDTH: usize = 640;
    const HEIGHT: usize = 640;
    const PALE: u8 = 50;

    fn in_bar(x: usize, y: usize) -> bool {
        (200..440).contains(&x) && (120..520).contains(&y) && x % 14 < 5
    }

    /// Lines of black strokes with edges `soft` pixels wide, over bars as
    /// pale as asked for.
    fn page(soft: usize, pale: u8) -> Plane {
        let value = |x: usize, y: usize| {
            let stroke = (x % 23)
                .abs_diff(11)
                .max((y % 38).abs_diff(19).saturating_sub(6));
            let letter = match stroke {
                0..3 => 210,
                _ => 210 - 210 * (stroke - 2).min(soft + 1) / (soft + 1),
            };
            (letter as u8).max(if in_bar(x, y) { pale } else { 0 })
        };
        Plane {
            width: WIDTH,
            height: HEIGHT,
            values: (0..WIDTH * HEIGHT)
                .map(|i| value(i % WIDTH, i / WIDTH))
                .collect(),
        }
    }

    /// The ink before and after pale strokes are looked for.
    fn inks(contrast: &Plane) -> [Vec<u8>; 2] {
        let (mut ink, limits) = find_ink(contrast, 200.0);
        let before = ink.to_pixels();
        add_pale_ink(&mut ink, contrast, &limits, 200.0);
        [before, ink.to_pixels()]
    }

    #[test]
    fn pale_strokes_go_on_between_black_letters() {
        let contrast = page(1, PALE);
        let missing = inks(&contrast).map(|ink| {
            let bars = (0..ink.len()).filter(|&i| in_bar(i % WIDTH, i / WIDTH));
            bars.filter(|&i| ink[i] == 0).count()
        });
        assert!(missing[0] > 5000, "{missing:?}");
        assert!(missing[1] < missing[0] / 20, "{missing:?}");
    }

    #[test]
    fn what_was_ink_stays_ink_and_paper_stays_paper() {
        let contrast = page(1, PALE);
        let [before, after] = inks(&contrast);
        assert!(
            before
                .iter()
                .zip(&after)
                .all(|(before, after)| before <= after)
        );
        let on_paper = after.iter().zip(&contrast.values);
        assert!(
            on_paper
                .filter(|&(_, value)| *value == 0)
                .all(|(ink, _)| *ink == 0)
        );
    }

    #[test]
    fn the_edges_of_letters_are_not_pale_ink() {
        for soft in [0, 1, 2, 3, 5] {
            let [before, after] = inks(&page(soft, 0));
            assert!(before == after, "{soft}");
        }
    }

    #[test]
    fn what_is_fainter_than_ink_is_left_out() {
        let [before, after] = inks(&page(1, FAINTEST_INK - 5));
        assert!(before == after);
    }
}
