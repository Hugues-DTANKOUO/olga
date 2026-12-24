//! The image built from the planes, row after row.

use std::ops::Range;

use super::color::{self, Palette, Rows};
use super::plane::{ABOVE, Plane};
use super::transform::SIDE;

/// The image built so far.
pub(super) struct Picture {
    pub(super) samples: Vec<u8>,
    width: usize,
    height: usize,
    rows_done: usize,
    /// Pixels in a unit, across and down.
    unit: (usize, usize),
    /// How much colours are stretched to match the lightness.
    stretch: (usize, usize),
    /// Whether each unit of the present row has colours, and then of the
    /// previous row.
    pub(super) tinted: Vec<bool>,
    tinted_before: Vec<bool>,
    /// The places with colours in rows that depend on this unit only, and in
    /// those that also depend on the unit above.
    places: [Vec<Range<usize>>; 2],
    palette: Palette,
}

impl Picture {
    pub(super) fn new(
        (width, height): (usize, usize),
        channels: usize,
        stretch: (usize, usize),
    ) -> Option<Self> {
        let unit = (stretch.0 * SIDE, stretch.1 * SIDE);
        let units = width.div_ceil(unit.0);
        Some(Self {
            samples: vec![0; width.checked_mul(height)?.checked_mul(channels)?],
            width,
            height,
            rows_done: 0,
            unit,
            stretch,
            tinted: Vec::with_capacity(units),
            tinted_before: vec![false; units],
            places: [Vec::new(), Vec::new()],
            palette: Palette::new(stretch, units * unit.0),
        })
    }

    /// Write the rows that the planes complete.
    pub(super) fn add(&mut self, planes: &mut [Plane<'_>], last: bool) {
        let (across, down) = self.stretch;
        // Where colours are stretched downwards, the last rows wait for the
        // colours of the next unit.
        let waiting = if down == 2 { ABOVE } else { 0 };
        let start = if self.rows_done == 0 {
            ABOVE
        } else {
            ABOVE - waiting
        };
        let end = ABOVE + self.unit.1 - if last { 0 } else { waiting };
        self.find_places();
        let stride = self.width * if planes.len() == 1 { 1 } else { 3 };
        for y in (start..end).take(self.height - self.rows_done) {
            let pixels = &mut self.samples[self.rows_done * stride..][..stride];
            self.rows_done += 1;
            let [lightness, blue, red] = planes else {
                pixels.copy_from_slice(&planes[0].row(y)[..stride]);
                continue;
            };
            let lightness = lightness.row(y);
            let near = if down == 2 { y / 2 + ABOVE / 2 } else { y };
            // The row on the other side of this one, or the nearest at a border.
            let far = match (down, y % 2) {
                (2, 0) if self.rows_done > 1 => near - 1,
                (2, 1) if self.rows_done < self.height => near + 1,
                _ => near,
            };
            // What the last blocks hold past the edges is not part of the image.
            let width = self.width.div_ceil(across);
            let colours = [blue, red].map(|plane| Rows {
                near: &plane.row(near)[..width],
                far: &plane.row(far)[..width],
                upper: y % 2 == 0,
            });
            let places = &self.places[usize::from(y < ABOVE + waiting)];
            let mut done = 0;
            for place in places {
                let start = place.start * across;
                let end = (place.end * across).min(self.width);
                color::spread(&lightness[done..start], &mut pixels[done * 3..start * 3]);
                let pixels = &mut pixels[start * 3..end * 3];
                self.palette
                    .paint(&lightness[start..end], colours, place.clone(), pixels);
                done = end;
            }
            color::spread(&lightness[done..self.width], &mut pixels[done * 3..]);
        }
        std::mem::swap(&mut self.tinted, &mut self.tinted_before);
        self.tinted.clear();
        for plane in planes {
            plane.keep_last_rows();
        }
    }

    /// Find which colour samples of a row to paint: most paper is gray.
    fn find_places(&mut self) {
        /// Gray gaps up to this wide are not worth a change of method.
        const GAP: usize = 16;
        let width = self.width.div_ceil(self.stretch.0);
        let unit = self.unit.0 / self.stretch.0;
        for (above, places) in self.places.iter_mut().enumerate() {
            places.clear();
            for (index, (tinted, before)) in self.tinted.iter().zip(&self.tinted_before).enumerate()
            {
                if !(*tinted || above == 1 && *before) {
                    continue;
                }
                // Stretching carries colours one sample further. Taking more
                // makes lengths that vectors divide.
                let start = (index * unit).saturating_sub(4).min(width);
                let end = ((index + 1) * unit + 4).min(width);
                match places.last_mut() {
                    Some(last) if start <= last.end + GAP => last.end = end,
                    _ => places.push(start..end),
                }
            }
        }
    }
}
