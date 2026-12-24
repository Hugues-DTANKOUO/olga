//! JPEG reading and writing.

use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::jpeg_decode;
use super::raster::Raster;

mod encoder;
mod huffman;
mod layout;
mod planes;
mod quantize;
mod scans;
mod transform;

/// How finely the colours of an image are stored, compared with its lightness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Colors {
    /// As finely.
    Full,
    /// Half as finely in both directions, which the eye does not notice at
    /// the resolution of a photograph.
    Halved,
}

/// Encode a gray or RGB image, with a quality from 1 to 100. `None` when it is
/// empty, or has a side above 65,535.
pub(super) fn encode(image: &Raster, quality: u8, colors: Colors) -> Option<Vec<u8>> {
    encoder::encode(image, quality, colors)
}

/// How much detail a JPEG gives up: the sum of its first quantization table.
/// `None` when the data is not a JPEG.
pub(super) fn coarseness(data: &[u8]) -> Option<u32> {
    const TABLE: u8 = 0xDB;
    const SCAN: u8 = 0xDA;
    let mut rest = data.strip_prefix(&[0xFF, 0xD8])?;
    loop {
        let (&[0xFF, marker], after) = rest.split_first_chunk()? else {
            return None;
        };
        if marker == 0xFF {
            rest = &rest[1..];
            continue;
        }
        let (length, _) = after.split_first_chunk()?;
        let segment = after.get(2..usize::from(u16::from_be_bytes(*length)))?;
        match marker {
            SCAN => return None,
            TABLE => {
                let (&kind, values) = segment.split_first()?;
                return Some(if kind >> 4 == 0 {
                    values.get(..64)?.iter().map(|&v| u32::from(v)).sum()
                } else {
                    let (pairs, _) = values.get(..128)?.as_chunks();
                    pairs
                        .iter()
                        .map(|&v| u32::from(u16::from_be_bytes(v)))
                        .sum()
                });
            }
            _ => rest = &after[segment.len() + 2..],
        }
    }
}

/// Decode a gray or colour JPEG of at most `max_pixels`.
///
/// `None` for anything else: CMYK, damaged data, or more samples than
/// announced to the caller.
pub(super) fn decode(data: &[u8], max_pixels: usize) -> Option<Raster> {
    jpeg_decode::decode(data, max_pixels).or_else(|| decode_any(data, max_pixels))
}

/// Decode with a general decoder, which knows more kinds of images and judges
/// which damaged ones are worth showing.
pub(super) fn decode_any(data: &[u8], max_pixels: usize) -> Option<Raster> {
    let limits = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX));
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), limits);
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    if width == 0 || height == 0 || width.checked_mul(height)? > max_pixels {
        return None;
    }
    let (channels, colorspace) = match decoder.input_colorspace()? {
        ColorSpace::Luma => (1, ColorSpace::Luma),
        ColorSpace::YCbCr | ColorSpace::RGB => (3, ColorSpace::RGB),
        _ => return None,
    };
    decoder.set_options(limits.jpeg_set_out_colorspace(colorspace));
    let samples = decoder.decode().ok()?;
    (samples.len() == width * height * channels).then_some(Raster {
        width,
        height,
        channels,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(size: (usize, usize), channels: usize, sample: impl FnMut(usize) -> u8) -> Raster {
        let (width, height) = size;
        Raster {
            width,
            height,
            channels,
            samples: (0..width * height * channels).map(sample).collect(),
        }
    }

    /// Random samples, always the same.
    fn noise() -> impl FnMut(usize) -> u8 {
        let mut state = 1u32;
        move |_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        }
    }

    /// Encode and decode, and return the root of the mean square error.
    fn error(image: &Raster, quality: u8, colors: Colors) -> f64 {
        let jpeg = encode(image, quality, colors).unwrap();
        let read = decode(&jpeg, image.width * image.height).unwrap();
        assert_eq!(
            (read.width, read.height, read.channels),
            (image.width, image.height, image.channels)
        );
        let square = |(&a, &b)| (f64::from(a) - f64::from(b)).powi(2);
        let sum: f64 = read.samples.iter().zip(&image.samples).map(square).sum();
        (sum / image.samples.len() as f64).sqrt()
    }

    #[test]
    fn every_size_can_be_read() {
        let sizes = [
            (1, 1),
            (7, 9),
            (17, 16),
            (16, 17),
            (33, 1),
            (1, 40),
            (100, 70),
        ];
        for size in sizes {
            for channels in [1, 3] {
                // Slow waves, of another phase in each channel.
                let waves = image(size, channels, |i| {
                    let (x, y) = (i / channels % size.0, i / channels / size.0);
                    let wave = (x as f64 / 20.0 + (i % channels) as f64).sin();
                    (128.0 + 90.0 * wave * (y as f64 / 15.0).cos()) as u8
                });
                for colors in [Colors::Full, Colors::Halved] {
                    let error = |quality| error(&waves, quality, colors);
                    assert!(error(95) < 3.0, "{size:?} {channels} {colors:?}");
                    assert!(error(50) < 6.0, "{size:?} {channels} {colors:?}");
                    error(1);
                }
            }
        }
    }

    #[test]
    fn noise_is_kept_at_the_highest_quality() {
        // Long codes and large levels, and bytes that look like markers.
        for (channels, limit) in [(1, 1.0), (3, 1.5)] {
            let noise = image((200, 150), channels, noise());
            assert!(error(&noise, 100, Colors::Full) < limit);
        }
        let mut noise = noise();
        let extreme = image((64, 64), 1, |i| if noise(i) < 128 { 0 } else { 255 });
        assert!(error(&extreme, 100, Colors::Full) < 1.0);
    }

    #[test]
    fn plain_paper_is_exact_and_takes_no_room() {
        // More blocks than a single run of empty ones can hold.
        for shade in [0, 128, 255] {
            let paper = image((2000, 1200), 1, |_| shade);
            assert_eq!(error(&paper, 60, Colors::Full), 0.0);
            assert!(encode(&paper, 60, Colors::Full).unwrap().len() < 5000);
        }
    }

    #[test]
    fn small_images_use_a_single_pass() {
        const BASELINE: u8 = 0xC0;
        const PROGRESSIVE: u8 = 0xC2;
        let frame = |image: &Raster| {
            let jpeg = encode(image, 78, Colors::Halved).unwrap();
            let starts = |marker| jpeg.windows(4).any(|w| w == [0xFF, marker, 0, 17]);
            (starts(BASELINE), starts(PROGRESSIVE))
        };
        assert_eq!(frame(&image((24, 24), 3, noise())), (true, false));
        let paper = image((800, 800), 3, |_| 250);
        assert_eq!(frame(&paper), (false, true));
    }

    #[test]
    fn what_jpeg_cannot_describe_is_refused() {
        let refused = |image: &Raster| encode(image, 60, Colors::Full).is_none();
        assert!(refused(&image((0, 5), 1, |_| 0)));
        assert!(refused(&image((5, 0), 3, |_| 0)));
        assert!(refused(&image((65_536, 1), 1, |_| 0)));
        assert!(refused(&image((8, 8), 2, |_| 0)));
        let mut short = image((8, 8), 3, |_| 0);
        short.samples.pop();
        assert!(refused(&short));
    }

    #[test]
    fn coarseness_follows_quality() {
        let image = image((64, 48), 1, |i| (i * 7 % 251) as u8);
        let coarseness = |quality| {
            let jpeg = encode(&image, quality, Colors::Full).unwrap();
            for length in 0..jpeg.len() {
                let _ = super::coarseness(&jpeg[..length]);
            }
            super::coarseness(&jpeg).unwrap()
        };
        // The tables that mozjpeg makes from the same table for these.
        assert_eq!(coarseness(1), 285_200);
        assert_eq!(coarseness(40), 7138);
        assert_eq!(coarseness(60), 4563);
        assert_eq!(coarseness(80), 2278);
        assert_eq!(coarseness(100), 64);
        assert_eq!(super::coarseness(b"not a JPEG"), None);
    }
}
