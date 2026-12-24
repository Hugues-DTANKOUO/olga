//! JPEG reading and writing.

use mozjpeg_rs::{Encoder, Preset, Subsampling};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::raster::Raster;

/// How finely the colours of an image are stored, compared with its lightness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Colors {
    /// As finely.
    Full,
    /// Half as finely in both directions, which the eye does not notice at
    /// the resolution of a photograph.
    Halved,
}

/// Below this many bytes, the tables that a progressive JPEG repeats for each
/// of its passes may weigh more than what they save.
const SMALL: usize = 4096;

/// Encode an image. `None` when the encoder refuses it.
pub(super) fn encode(image: &Raster, quality: u8, colors: Colors) -> Option<Vec<u8>> {
    let (width, height) = (image.width as u32, image.height as u32);
    let encode = |preset| {
        let encoder = Encoder::new(preset)
            .quality(quality)
            .subsampling(match colors {
                Colors::Full => Subsampling::S444,
                Colors::Halved => Subsampling::S420,
            });
        match image.channels {
            1 => encoder.encode_gray(&image.samples, width, height),
            _ => encoder.encode_rgb(&image.samples, width, height),
        }
        .ok()
    };
    let progressive = encode(Preset::ProgressiveBalanced)?;
    if progressive.len() > SMALL {
        return Some(progressive);
    }
    let baseline = encode(Preset::BaselineBalanced)?;
    Some(if baseline.len() < progressive.len() {
        baseline
    } else {
        progressive
    })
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

    #[test]
    fn coarseness_follows_quality() {
        let samples = (0..64 * 48).map(|i| (i * 7 % 251) as u8).collect();
        let image = Raster {
            width: 64,
            height: 48,
            channels: 1,
            samples,
        };
        let coarseness = |quality| {
            let jpeg = encode(&image, quality, Colors::Full).unwrap();
            for length in 0..jpeg.len() {
                let _ = super::coarseness(&jpeg[..length]);
            }
            super::coarseness(&jpeg).unwrap()
        };
        assert!(coarseness(40) > coarseness(60));
        assert!(coarseness(60) > coarseness(80));
        assert_eq!(super::coarseness(b"not a JPEG"), None);
    }
}
