//! From planes to pixels: colours stretched to the size of the lightness,
//! then turned into red, green and blue. Same numbers as libjpeg.
//!
//! The loops have the shape that compilers turn into vectors, on ARM and x86.

use std::ops::Range;

/// Pixels converted together, few enough to stay in registers.
const BATCH: usize = 16;

/// Write gray pixels.
pub(super) fn spread(lightness: &[u8], pixels: &mut [u8]) {
    for (pixel, &y) in pixels.chunks_exact_mut(3).zip(lightness) {
        // One by one: whole pixels keep the compiler from using vectors.
        pixel[0] = y;
        pixel[1] = y;
        pixel[2] = y;
    }
}

/// Two rows of a colour plane: the nearest to the row to paint, and the next
/// nearest.
#[derive(Clone, Copy)]
pub(super) struct Rows<'a> {
    pub(super) near: &'a [u8],
    pub(super) far: &'a [u8],
    /// Whether the far row is above the near one.
    pub(super) upper: bool,
}

/// Stretches colours, and has room for that.
pub(super) struct Palette {
    /// How many times, across and down.
    stretch: (usize, usize),
    stretched: [Vec<u8>; 2],
}

impl Palette {
    /// For rows of at most `width` pixels.
    pub(super) fn new(stretch: (usize, usize), width: usize) -> Self {
        // Rounded up to whole batches, which are all computed.
        let stretched = vec![0; width.next_multiple_of(BATCH)];
        Self {
            stretch,
            stretched: [stretched.clone(), stretched],
        }
    }

    /// Write the pixels that the colour samples in `place` cover.
    pub(super) fn paint(
        &mut self,
        lightness: &[u8],
        colours: [Rows<'_>; 2],
        place: Range<usize>,
        pixels: &mut [u8],
    ) {
        for (rows, stretched) in colours.into_iter().zip(&mut self.stretched) {
            let stretched = &mut stretched[..place.len() * self.stretch.0];
            match self.stretch {
                (1, 1) => stretched.copy_from_slice(&rows.near[place.clone()]),
                (1, _) => {
                    let half = if rows.upper { 1 } else { 2 };
                    let rows = rows.near[place.clone()]
                        .iter()
                        .zip(&rows.far[place.clone()]);
                    for (sample, (&near, &far)) in stretched.iter_mut().zip(rows) {
                        *sample = ((u16::from(near) * 3 + u16::from(far) + half) >> 2) as u8;
                    }
                }
                (_, down) => widen(rows, place.clone(), down, stretched),
            }
        }
        let [blue, red] = &self.stretched;
        let (blue, _) = blue.as_chunks::<BATCH>();
        let (red, _) = red.as_chunks::<BATCH>();
        let (batches, rest) = lightness.as_chunks::<BATCH>();
        let (targets, target_rest) = pixels.as_chunks_mut::<{ 3 * BATCH }>();
        for (((target, y), cb), cr) in targets.iter_mut().zip(batches).zip(blue).zip(red) {
            *target = convert(y, cb, cr);
        }
        if !rest.is_empty() {
            let mut last = [0; BATCH];
            last[..rest.len()].copy_from_slice(rest);
            let colored = convert(&last, &blue[batches.len()], &red[batches.len()]);
            target_rest.copy_from_slice(&colored[..target_rest.len()]);
        }
    }
}

/// Stretch the samples in `place` to twice their width. In each direction,
/// three quarters come from the nearest sample and one from the next nearest.
fn widen(rows: Rows<'_>, place: Range<usize>, down: usize, stretched: &mut [u8]) {
    // Halves go up and down in turn, so that rounding does not tint the image.
    let (left_half, right_half) = if down == 2 { (8, 7) } else { (4, 8) };
    let mix = |near: u8, far: u8| u16::from(near) * 3 + u16::from(far);
    let pair = |before: u16, sample: u16, after: u16| {
        let left = (sample * 3 + before + left_half) >> 4;
        let right = (sample * 3 + after + right_half) >> 4;
        (left as u8, right as u8)
    };
    let (pairs, _) = stretched.as_chunks_mut::<2>();
    let last = rows.near.len() - 1;
    // Borders have a neighbour on one side only, and repeat themselves.
    for border in [0, last] {
        if place.contains(&border) {
            let at = |column: usize| mix(rows.near[column], rows.far[column]);
            let (before, after) = (border.saturating_sub(1), (border + 1).min(last));
            pairs[border - place.start] = pair(at(before), at(border), at(after)).into();
        }
    }
    let inside = place.start.max(1)..place.end.min(last);
    let near = &rows.near[inside.start - 1..inside.end + 1];
    let far = &rows.far[inside.start - 1..inside.end + 1];
    let pairs = pairs[inside.start - place.start..].iter_mut();
    for (target, (near, far)) in pairs.zip(near.windows(3).zip(far.windows(3))) {
        let [before, sample, after] = [0, 1, 2].map(|i| mix(near[i], far[i]));
        (target[0], target[1]) = pair(before, sample, after);
    }
}

#[inline(always)]
fn convert(lightness: &[u8; BATCH], blue: &[u8; BATCH], red: &[u8; BATCH]) -> [u8; 3 * BATCH] {
    let mut planes = [[0; BATCH]; 3];
    for i in 0..BATCH {
        let y = i16::from(lightness[i]);
        let (cb, cr) = (i16::from(blue[i]) - 128, i16::from(red[i]) - 128);
        let (wide_cb, wide_cr) = (i32::from(cb), i32::from(cr));
        // 1.402, then 0.714 with 0.344, then 1.772. What is above one is
        // added apart, so that the factors fit in 16 bits.
        let r = cr + ((26_345 * wide_cr + (1 << 15)) >> 16) as i16;
        let g = ((23_401 * wide_cr + 11_277 * wide_cb + (1 << 14) - 1) >> 15) as i16;
        let b = cb + ((25_297 * wide_cb + (1 << 14)) >> 15) as i16;
        planes[0][i] = (y + r).clamp(0, 255) as u8;
        planes[1][i] = (y - g).clamp(0, 255) as u8;
        planes[2][i] = (y + b).clamp(0, 255) as u8;
    }
    let [red, green, blue] = &planes;
    let mut pixels = [0; 3 * BATCH];
    for (i, pixel) in pixels.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        *pixel = [red[i], green[i], blue[i]];
    }
    pixels
}
