//! Lightness and colours of an image, a few rows at a time.

use super::super::raster::Raster;
use super::Colors;
use super::transform::TILE;

/// Samples are centred on zero and doubled, as the transform wants them.
const CENTER: i16 = 256;

/// The rows of samples of one row of coding units.
pub(super) struct Strip {
    /// Samples of a row, the edge repeated up to a whole number of tiles.
    pub(super) stride: usize,
    /// Lightness, then blue and red differences if there are colours.
    pub(super) planes: Vec<Vec<i16>>,
}

/// Reads an image from top to bottom.
pub(super) struct Planes<'a> {
    image: &'a Raster,
    halved: bool,
    /// Rows of the image in a strip.
    pub(super) rows: usize,
    /// Colour differences of two rows, before they are halved.
    differences: [Vec<i16>; 4],
}

impl<'a> Planes<'a> {
    pub(super) fn new(image: &'a Raster, colors: Colors) -> (Self, Strip) {
        let halved = image.channels == 3 && colors == Colors::Halved;
        let rows = if halved { 16 } else { 8 };
        // Twice a tile: half of it is a whole number of tiles too.
        let stride = image.width.next_multiple_of(2 * 8 * TILE);
        let planes = (0..image.channels)
            .map(|plane| vec![0; stride * if plane == 0 { rows } else { 8 }])
            .collect();
        let row = || vec![0; if halved { stride } else { 0 }];
        let differences = [row(), row(), row(), row()];
        let planes_of_image = Self {
            image,
            halved,
            rows,
            differences,
        };
        (planes_of_image, Strip { stride, planes })
    }

    /// Fill `strip` with the rows that start at `top`.
    pub(super) fn read(&mut self, top: usize, strip: &mut Strip) {
        let image = self.image;
        let length = image.width * image.channels;
        let source = |row: usize| {
            let row = (top + row).min(image.height - 1);
            &image.samples[row * length..][..length]
        };
        let stride = strip.stride;
        let (light, colors) = strip.planes.split_at_mut(1);
        let light = light[0].chunks_exact_mut(stride);
        let [blue, red] = colors else {
            for (row, light) in light.enumerate() {
                for (light, &sample) in light.iter_mut().zip(source(row)) {
                    *light = 2 * i16::from(sample) - CENTER;
                }
                repeat_edge(light, image.width);
            }
            return;
        };
        if !self.halved {
            let blue = blue.chunks_exact_mut(stride);
            let red = red.chunks_exact_mut(stride);
            for (row, ((light, blue), red)) in light.zip(blue).zip(red).enumerate() {
                separate(source(row), light, blue, red);
                for plane in [light, blue, red] {
                    repeat_edge(plane, image.width);
                }
            }
            return;
        }
        let [blue_0, red_0, blue_1, red_1] = &mut self.differences;
        for (row, light) in light.enumerate() {
            let (b, r) = if row % 2 == 0 {
                (&mut *blue_0, &mut *red_0)
            } else {
                (&mut *blue_1, &mut *red_1)
            };
            separate(source(row), light, b, r);
            for plane in [light, b, r] {
                repeat_edge(plane, image.width);
            }

            if row % 2 == 1 {
                let half = row / 2 * stride..row / 2 * stride + stride / 2;
                halve(blue_0, blue_1, &mut blue[half.clone()]);
                halve(red_0, red_1, &mut red[half]);
            }
        }
    }
}

fn repeat_edge(row: &mut [i16], width: usize) {
    let edge = row[width - 1];
    row[width..].fill(edge);
}

/// Lightness, blue and red differences of a row of RGB pixels (JFIF).
fn separate(pixels: &[u8], light: &mut [i16], blue: &mut [i16], red: &mut [i16]) {
    /// `x · factor / 65536`, rounded.
    #[inline(always)]
    fn times(x: i16, factor: i16) -> i16 {
        ((i32::from(x) * i32::from(factor) + (1 << 15)) >> 16) as i16
    }
    let pixels = pixels.as_chunks::<3>().0;
    for (((pixel, light), blue), red) in pixels.iter().zip(light).zip(blue).zip(red) {
        let (r, g, b) = (
            i16::from(pixel[0]),
            i16::from(pixel[1]),
            i16::from(pixel[2]),
        );
        // Differences are blown up to keep their precision in sixteen bits.
        let doubled = 2 * g + times((r - g) << 7, 306) + times((b - g) << 7, 117);
        *light = doubled - CENTER;
        *blue = times((2 * b - doubled) << 6, 578);
        *red = times((2 * r - doubled) << 6, 730);
    }
}

/// Average of every two samples of two rows.
fn halve(upper: &[i16], lower: &[i16], out: &mut [i16]) {
    let pairs = upper
        .as_chunks::<2>()
        .0
        .iter()
        .zip(lower.as_chunks::<2>().0);
    for (out, (a, b)) in out.iter_mut().zip(pairs) {
        *out = (a[0] + a[1] + b[0] + b[1] + 2) >> 2;
    }
}
