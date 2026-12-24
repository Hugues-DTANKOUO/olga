use mozjpeg_rs::{Encoder, Preset, Subsampling};

use super::super::jpeg::{self, decode_any};
use super::*;

const SAMPLINGS: [Subsampling; 4] = [
    Subsampling::S444,
    Subsampling::S422,
    Subsampling::S420,
    Subsampling::S440,
];

/// Numbers without any order, always the same.
struct Random(u32);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as usize % limit
    }
}

/// Blank paper with dark strokes, a coloured stamp and a grainy photograph.
fn page(width: usize, height: usize) -> Raster {
    let mut random = Random(1);
    let mut samples = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let stamp = (x * 2).abs_diff(width) + (y * 2).abs_diff(height);
            let grain = random.below(90) as u8;
            samples.extend(match (x, y) {
                _ if y % 11 < 2 && x % 7 < 5 && y * 2 < height => [20, 22, 30],
                _ if stamp < width / 2 => [200, 40 + grain / 8, 60],
                _ if y * 4 > height * 3 => [grain * 2, 100 + grain, 200 - grain],
                _ => [244; 3],
            });
        }
    }
    Raster {
        width,
        height,
        channels: 3,
        samples,
    }
}

/// Black and white at random: as many and as large coefficients as possible.
fn noise(width: usize, height: usize) -> Raster {
    let mut random = Random(2);
    let samples = (0..width * height * 3).map(|_| 255 * random.below(2) as u8);
    Raster {
        width,
        height,
        channels: 3,
        samples: samples.collect(),
    }
}

fn encoder(sampling: Subsampling, quality: u8) -> Encoder {
    Encoder::new(Preset::BaselineBalanced)
        .subsampling(sampling)
        .quality(quality)
}

fn encode(encoder: &Encoder, image: &Raster) -> Vec<u8> {
    let (width, height) = (image.width as u32, image.height as u32);
    encoder.encode_rgb(&image.samples, width, height).unwrap()
}

fn encode_gray(encoder: &Encoder, image: &Raster) -> Vec<u8> {
    let (width, height) = (image.width as u32, image.height as u32);
    encoder.encode_gray(&image.luma(), width, height).unwrap()
}

/// The image is for this decoder, and the general one finds the same pixels.
#[track_caller]
fn assert_same(jpeg: &[u8]) {
    let ours = decode(jpeg, usize::MAX).expect("a plain image");
    let reference = decode_any(jpeg, usize::MAX).unwrap();
    let size = |image: &Raster| (image.width, image.height, image.channels);
    assert_eq!(size(&ours), size(&reference));
    assert!(ours.samples == reference.samples, "{:?}", size(&ours));
}

#[test]
fn pixels_are_those_of_the_general_decoder() {
    let sizes = [
        (1, 1),
        (8, 8),
        (16, 16),
        (17, 33),
        (31, 15),
        (97, 82),
        (200, 130),
    ];
    for (width, height) in sizes {
        for sampling in SAMPLINGS {
            for quality in [25, 75, 100] {
                let encoder = encoder(sampling, quality);
                assert_same(&encode(&encoder, &page(width, height)));
                assert_same(&encode(&encoder, &noise(width, height)));
            }
        }
        for quality in [25, 100] {
            let encoder = encoder(Subsampling::S444, quality);
            assert_same(&encode_gray(&encoder, &page(width, height)));
            assert_same(&encode_gray(&encoder, &noise(width, height)));
        }
    }
}

#[test]
fn restarts() {
    let image = page(130, 70);
    for sampling in SAMPLINGS {
        for interval in [1, 3, 9, 1000] {
            let encoder = encoder(sampling, 80).restart_interval(interval);
            assert_same(&encode(&encoder, &image));
        }
    }
    // One restart missing, or two in the wrong order.
    let jpeg = encode(&encoder(Subsampling::S420, 80).restart_interval(3), &image);
    let restart = |code| {
        jpeg.windows(2)
            .position(|pair| pair == [0xFF, code])
            .unwrap()
    };
    let (first, second) = (restart(0xD0), restart(0xD1));
    let mut missing = jpeg.clone();
    missing.drain(first..second);
    assert!(decode(&missing, usize::MAX).is_none());
    let mut swapped = jpeg.clone();
    (swapped[first + 1], swapped[second + 1]) = (0xD1, 0xD0);
    assert!(decode(&swapped, usize::MAX).is_none());
}

/// Put a segment at the start of a file.
fn insert_marker(jpeg: &[u8], marker: u8, body: &[u8]) -> Vec<u8> {
    let mut segment = vec![0xFF, marker];
    segment.extend((body.len() as u16 + 2).to_be_bytes());
    segment.extend(body);
    [&jpeg[..2], &segment, &jpeg[2..]].concat()
}

#[test]
fn colours_follow_markers() {
    let jpeg = encode(&encoder(Subsampling::S444, 80), &page(40, 40));
    let adobe = |transform| [b"Adobe\0\x64\0\0\0\0".as_slice(), &[transform]].concat();
    assert_same(&jpeg);
    assert_same(&insert_marker(&jpeg, 0xEE, &adobe(1)));
    // The encoder starts with a JFIF marker, which settles the matter.
    assert_same(&insert_marker(&jpeg, 0xEE, &adobe(0)));
    assert_eq!(&jpeg[2..4], &[0xFF, 0xE0]);
    let after = 4 + usize::from(u16::from_be_bytes([jpeg[4], jpeg[5]]));
    let bare = [&jpeg[..2], &jpeg[after..]].concat();
    assert_same(&bare);
    let rgb = insert_marker(&bare, 0xEE, &adobe(0));
    assert!(decode(&rgb, usize::MAX).is_none());
    assert!(jpeg::decode(&rgb, usize::MAX).is_some());
}

#[test]
fn progressive_images_go_to_the_general_decoder() {
    let image = page(60, 40);
    let encoder = Encoder::new(Preset::ProgressiveBalanced);
    let jpeg = encode(&encoder, &image);
    assert!(decode(&jpeg, usize::MAX).is_none());
    assert!(jpeg::decode(&jpeg, usize::MAX).is_some());
}

#[test]
fn large_images_are_refused() {
    let jpeg = encode(&encoder(Subsampling::S420, 80), &page(50, 30));
    assert!(decode(&jpeg, 50 * 30).is_some());
    assert!(decode(&jpeg, 50 * 30 - 1).is_none());
}

#[test]
fn truncated_images_go_to_the_general_decoder() {
    let jpegs = [
        encode(&encoder(Subsampling::S420, 60), &page(70, 50)),
        encode(
            &encoder(Subsampling::S444, 60).restart_interval(2),
            &page(33, 20),
        ),
        encode_gray(&encoder(Subsampling::S444, 60), &page(70, 50)),
    ];
    for jpeg in jpegs {
        for length in 0..jpeg.len() {
            assert!(decode(&jpeg[..length], usize::MAX).is_none());
        }
    }
}

/// Damage that this decoder does not notice must be harmless: the general
/// decoder accepts the image too, and sees the same.
#[test]
fn damaged_images_are_judged_by_the_general_decoder() {
    let mut random = Random(3);
    let (mut kept, mut refused) = (0, 0);
    for sampling in SAMPLINGS {
        let encoder = encoder(sampling, 70).restart_interval(4);
        let jpeg = encode(&encoder, &page(48, 40));
        for _ in 0..1000 {
            let mut damaged = jpeg.clone();
            for _ in 0..=random.below(3) {
                // The header is where most rules are.
                let end = [damaged.len(), 700][random.below(2)].min(damaged.len());
                let place = random.below(end);
                damaged[place] = match random.below(3) {
                    0 => 0xFF,
                    1 => damaged[place] ^ 1 << random.below(8),
                    _ => random.below(256) as u8,
                };
            }
            // A size in the header may be anything.
            let max_pixels = 1 << 16;
            let ours = decode(&damaged, max_pixels);
            let Some(ours) = ours else {
                refused += 1;
                continue;
            };
            kept += 1;
            let reference = decode_any(&damaged, max_pixels).expect("an accepted image");
            assert_eq!(
                (ours.width, ours.height),
                (reference.width, reference.height)
            );
            assert!(ours.samples == reference.samples);
        }
    }
    assert!(
        kept > 300 && refused > 300,
        "{kept} kept, {refused} refused"
    );
}
