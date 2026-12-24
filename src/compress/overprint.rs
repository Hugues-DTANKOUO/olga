//! Finds dark text printed under or over a coloured stamp.

use super::bitmap::Bitmap;
use super::density::dense_places;
use super::layers::{contrast_row, scaled};
use super::raster::{Plane, Raster};
use super::words::each_pixel;

/// Find neutral dark text that crosses lighter or coloured ink.
pub(super) fn find_overprint(
    page: &Raster,
    contrast: &Plane,
    ink: &Bitmap,
    dpi: f64,
) -> Option<(Bitmap, Vec<u8>)> {
    /// Share of the surroundings, out of 255, that light ink and coloured ink
    /// take up in a stamp. Letters have light edges, but no coloured ones, so
    /// a thin coloured line is enough to tell.
    const LIGHT_NEARBY: u8 = 76;
    const COLOR_NEARBY: u8 = 12;
    /// Dark specks inside a stamp are its own texture: text is denser.
    const TEXT_NEARBY: u8 = 30;
    let kinds = match page.channels {
        1 => Kinds::of::<1>(page, ink),
        _ => Kinds::of::<3>(page, ink),
    };
    // A stamp is a few square centimetres of it, not the edges of letters.
    let smallest_stamp = (dpi * dpi / 20.0) as usize;
    if kinds.light.count() < smallest_stamp {
        return None;
    }
    let radius = scaled(9.0, dpi);
    // The heart of the letters.
    let mut heart = dense_places(&kinds.light, &kinds.dark, radius, LIGHT_NEARBY);
    // Where the colour tells them from the stamp, take their gray edges too:
    // what is neutral and touches a heart. The rest is a pale stamp.
    let mut text;
    if kinds.colored.count() < smallest_stamp {
        text = heart;
    } else {
        text = dense_places(&kinds.colored, &kinds.neutral, radius, COLOR_NEARBY);
        for y in 0..ink.height() {
            let near_color = text.row(y).iter().zip(kinds.dark.row(y));
            for (heart, (near_color, dark)) in heart.row_mut(y).iter_mut().zip(near_color) {
                *heart |= near_color & dark;
            }
        }
        let touching = heart.dilated(1);
        for y in 0..ink.height() {
            let hearts = heart.row(y).iter().zip(touching.row(y));
            for (text, (heart, touching)) in text.row_mut(y).iter_mut().zip(hearts) {
                *text = *text & touching | heart;
            }
        }
    }
    let over = dense_places(&text, &text, scaled(2.0, dpi), TEXT_NEARBY);
    (over.count() > 60).then(|| {
        let color = mean_color(page, contrast, &over);
        (over, color)
    })
}

/// The pixels of ink, by what they look like.
struct Kinds {
    light: Bitmap,
    colored: Bitmap,
    /// Not coloured.
    neutral: Bitmap,
    /// Neutral and dark.
    dark: Bitmap,
}

impl Kinds {
    fn of<const CHANNELS: usize>(page: &Raster, ink: &Bitmap) -> Self {
        const DARK: u8 = 125;
        const LIGHT: u8 = 135;
        const COLORED: u8 = 55;
        /// Below this, a tint is noise of the scanner.
        const TINTED: u8 = 24;
        let blank = || Bitmap::blank(page.width, page.height);
        let mut kinds = Self {
            light: blank(),
            colored: blank(),
            neutral: blank(),
            dark: blank(),
        };
        let (pixels, _) = page.samples.as_chunks::<CHANNELS>();
        for (y, row) in pixels.chunks_exact(page.width).enumerate() {
            for (i, &word) in ink
                .row(y)
                .iter()
                .enumerate()
                .filter(|(_, word)| **word != 0)
            {
                let row = &row[i * 64..];
                let mut last = [[0; CHANNELS]; 64];
                let pixels = row.first_chunk::<64>().unwrap_or_else(|| {
                    last[..row.len()].copy_from_slice(row);
                    &last
                });
                let (mut light, mut colored, mut dark) = ([0u8; 64], [0u8; 64], [0u8; 64]);
                for (k, pixel) in pixels.iter().enumerate() {
                    let luma = luma(pixel);
                    let saturation = saturation(pixel);
                    let is_tinted = (saturation > TINTED) & (saturation >= (255 - luma) / 2);
                    colored[k] = u8::from((saturation > COLORED) | is_tinted);
                    light[k] = u8::from((saturation > COLORED) | (luma > LIGHT));
                    dark[k] = u8::from(luma < DARK);
                }
                let (light, colored, dark) = (pack(&light), pack(&colored), pack(&dark));
                kinds.light.row_mut(y)[i] = light & word;
                kinds.colored.row_mut(y)[i] = colored & word;
                kinds.neutral.row_mut(y)[i] = word & !colored;
                kinds.dark.row_mut(y)[i] = dark & !colored & word;
            }
        }
        kinds
    }
}

/// Lightness, as in [`Raster::luma`].
fn luma<const CHANNELS: usize>(pixel: &[u8; CHANNELS]) -> u8 {
    match pixel[..] {
        [r, g, b] => {
            ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29 + 128) >> 8) as u8
        }
        _ => pixel[0],
    }
}

fn saturation<const CHANNELS: usize>(pixel: &[u8; CHANNELS]) -> u8 {
    match pixel[..] {
        [r, g, b] => r.max(g).max(b) - r.min(g).min(b),
        _ => 0,
    }
}

/// The mean colour of some ink, that of the heart of its strokes above all.
fn mean_color(page: &Raster, contrast: &Plane, ink: &Bitmap) -> Vec<u8> {
    let mut sums = vec![0u64; page.channels];
    let mut weights = 0;
    let stride = page.width * page.channels;
    for (y, row) in page.samples.chunks_exact(stride).enumerate() {
        let contrast = contrast_row(contrast, y);
        each_pixel(ink.row(y).iter().copied(), |x| {
            let weight = u64::from(contrast[x]);
            weights += weight;
            for (sum, &sample) in sums.iter_mut().zip(&row[x * page.channels..]) {
                *sum += u64::from(sample) * weight;
            }
        });
    }
    sums.iter()
        .map(|sum| (sum / weights.max(1)) as u8)
        .collect()
}

/// Pack 64 pixels of 0 or 1, the first one in the highest bit.
fn pack(pixels: &[u8; 64]) -> u64 {
    /// Brings the eight bytes of a word together in its highest one.
    const GATHER: u64 = 0x8040_2010_0804_0201;
    pixels.as_chunks::<8>().0.iter().fold(0, |word, eight| {
        word << 8 | u64::from_le_bytes(*eight).wrapping_mul(GATHER) >> 56
    })
}
