//! JBIG2 encoder (ITU-T T.88) for one-bit images.
//!
//! Only the generic region is implemented: every pixel is predicted from its
//! neighbours and coded exactly. The other tool of the format, symbol
//! substitution, reuses one shape for all the letters that look alike. It
//! saves more and is known for silently turning a 6 into an 8, so it has no
//! place here.

use super::arithmetic::{ArithmeticCoder, MOST, ONE, Run};
use super::bitmap::Bitmap;

/// Encode a bitmap as the content of a `JBIG2Decode` stream.
pub(super) fn encode(bitmap: &Bitmap) -> Vec<u8> {
    let data = encode_generic_region(bitmap);
    let (width, height) = (bitmap.width() as u32, bitmap.height() as u32);
    let mut out = Vec::with_capacity(data.len() + 80);

    // Page information segment: number 0, type 48, page 1.
    segment_header(&mut out, 0, 48, 19);
    push_u32s(&mut out, &[width, height, 0, 0]); // size, unknown resolution
    out.extend([1, 0, 0]); // lossless, no striping

    // Immediate lossless generic region: number 1, type 39, page 1.
    segment_header(&mut out, 1, 39, 26 + data.len() as u32);
    push_u32s(&mut out, &[width, height, 0, 0]); // size, position
    out.push(0); // combine with OR
    out.push(0b1000); // template 0, typical prediction
    out.extend([3, 0xFF, 0xFD, 0xFF, 2, 0xFE, 0xFE, 0xFE]); // adaptive pixels
    out.extend(data);
    out
}

fn segment_header(out: &mut Vec<u8>, number: u32, kind: u8, length: u32) {
    push_u32s(out, &[number]);
    out.extend([kind, 0, 1]);
    push_u32s(out, &[length]);
}

fn push_u32s(out: &mut Vec<u8>, values: &[u32]) {
    out.extend(values.iter().flat_map(|v| v.to_be_bytes()));
}

/// Code the pixels with template 0 and typical prediction (§6.2.5).
fn encode_generic_region(bitmap: &Bitmap) -> Vec<u8> {
    /// Context of the "same as the row above" flag (figure 8).
    const TYPICAL: u32 = 0x9B25;
    let blank = vec![0; bitmap.width().div_ceil(64)];
    let mut coder = ArithmeticCoder::new();
    let most_blank = bitmap.width() / MOST + 1;
    let mut runs = vec![0; bitmap.width().min(BUFFER) + 2 * most_blank + 64 + CHUNK];
    let (mut above2, mut above) = (&blank[..], &blank[..]);
    let mut was_typical = false;
    for y in 0..bitmap.height() {
        let row = bitmap.row(y);
        let typical = row == above;
        coder.encode(&[ONE | TYPICAL << 1 | u32::from(typical != was_typical)]);
        was_typical = typical;
        if !typical {
            encode_row([above2, above, row], bitmap.width(), &mut runs, &mut coder);
        }
        (above2, above) = (above, row);
    }
    coder.finish()
}

/// Pixels read at a time.
const CHUNK: usize = 8;

/// Runs gathered before they are coded: few enough to stay in the cache, and
/// to keep a huge row from taking a huge buffer.
const BUFFER: usize = 4096;

/// Code the pixels of a row, given the two rows above it. `runs` is a buffer.
///
/// A context is made of pixels already coded: five on the second row above,
/// seven on the row above, four on the row itself.
fn encode_row(rows: [&[u64]; 3], width: usize, runs: &mut [Run], coder: &mut ArithmeticCoder) {
    // The current word of each row, between its two neighbours.
    let mut words = rows.map(|row| [0, 0, row[0]]);
    let (mut count, mut read) = (0, 0);
    for i in 0..rows[0].len() {
        if count >= BUFFER {
            coder.encode(&runs[..count]);
            count = 0;
        }
        for (words, row) in words.iter_mut().zip(rows) {
            *words = [words[1], words[2], row.get(i + 1).copied().unwrap_or(0)];
        }
        let [above2, above, row] = words;
        let first = i * 64;
        let mut busy = near_ink(above2, above, row);
        if width - first < 64 {
            busy &= !(!0 >> (width - first));
        }
        while busy != 0 {
            let start = busy.leading_zeros() as usize;
            busy |= !(!0 >> start);
            let end = busy.leading_ones() as usize;
            busy = if end == 64 { 0 } else { busy & !0 >> end };

            // All that was skipped is paper surrounded by paper.
            count += blank_runs(first + start - read, &mut runs[count..]);
            read = first + end;
            // Whole chunks, which the compiler vectorizes. What the last one
            // has in excess is overwritten.
            for x in (start..end).step_by(CHUNK) {
                let above2 = around(above2, x) << 11;
                let above = around(above, x) << 5;
                let row = around(row, x) >> 3;
                let chunk = &mut runs[count + x - start..][..CHUNK];
                for (i, run) in chunk.iter_mut().enumerate() {
                    let shift = 8 - i as u32;
                    *run = ONE
                        | above2 >> shift & 0x1F000
                        | above >> shift & 0x00FE0
                        | row >> shift & 0x0001F;
                }
            }
            count += end - start;
        }
    }
    count += blank_runs(width - read, &mut runs[count..]);
    coder.encode(&runs[..count]);
}

/// Write runs of paper surrounded by paper, and return how many it took.
#[inline(always)]
fn blank_runs(mut pixels: usize, runs: &mut [Run]) -> usize {
    let mut count = 0;
    while pixels > MOST {
        runs[count] = MOST as u32 * ONE;
        pixels -= MOST;
        count += 1;
    }
    runs[count] = pixels as u32 * ONE;
    count + usize::from(pixels > 0)
}

/// Sixteen pixels, from the fourth before `x`.
#[inline(always)]
fn around([before, word, after]: [u64; 3], x: usize) -> u32 {
    let from_before = before << 60 | word >> 4;
    let from_word = word << 60 | after >> 4;
    ((from_before << x | from_word >> 1 >> (63 - x)) >> 48) as u32
}

/// The pixels that are ink or have some in their context.
fn near_ink(above2: [u64; 3], above: [u64; 3], row: [u64; 3]) -> u64 {
    let or = |a: [u64; 3], b: [u64; 3]| [a[0] | b[0], a[1] | b[1], a[2] | b[2]];
    let before = |[before, word, _]: [u64; 3], by: u32| word >> by | before << (64 - by);
    let after = |[_, word, after]: [u64; 3], by: u32| word << by | after >> (64 - by);
    let both = or(above2, above);
    let all = or(both, row);
    all[1]
        | before(all, 1)
        | before(all, 2)
        | before(or(above, row), 3)
        | before(row, 4)
        | after(both, 1)
        | after(both, 2)
        | after(above, 3)
}

#[cfg(test)]
mod tests {
    use super::super::arithmetic::tests::Decoder;
    use super::*;

    fn decode(data: &[u8], width: usize, height: usize) -> Vec<u8> {
        let mut decoder = Decoder::new(data);
        let mut pixels = vec![0u8; width * height];
        let mut typical = 0;
        for y in 0..height {
            typical ^= decoder.decode(0x9B25);
            for x in 0..width {
                let at = |dx: isize, dy: usize| {
                    let x = x as isize + dx;
                    if x < 0 || x >= width as isize || y < dy {
                        return 0;
                    }
                    usize::from(pixels[(y - dy) * width + x as usize])
                };
                pixels[y * width + x] = if typical == 1 {
                    at(0, 1) as u8
                } else {
                    let window = |dy, range: std::ops::RangeInclusive<isize>| {
                        range.fold(0, |bits, dx| bits << 1 | at(dx, dy))
                    };
                    decoder.decode(
                        window(2, -2..=2) << 11 | window(1, -3..=3) << 4 | window(0, -4..=-1),
                    )
                };
            }
        }
        pixels
    }

    fn assert_round_trip(width: usize, height: usize, ink: impl Fn(usize, usize) -> bool) {
        let pixels: Vec<u8> = (0..width * height)
            .map(|i| u8::from(ink(i % width, i / width)))
            .collect();
        let bitmap = Bitmap::from_pixels(width, height, &pixels);
        let stream = encode(&bitmap);
        assert!(stream.ends_with(&[0xFF, 0xAC]));
        assert!(
            decode(&stream[11 + 19 + 11 + 26..], width, height) == pixels,
            "{width}x{height}"
        );
    }

    #[test]
    fn every_pixel_survives() {
        assert_round_trip(200, 100, |_, _| false);
        assert_round_trip(200, 100, |_, _| true);
        assert_round_trip(211, 97, |x, y| (x / 7 + y / 5) % 3 == 0);
        assert_round_trip(64, 64, |x, y| {
            (x as i32 - 32).pow(2) + (y as i32 - 32).pow(2) < 500
        });
        for (width, height) in [(1, 1), (1, 9), (2, 3), (3, 3), (4, 1), (5, 40)] {
            assert_round_trip(width, height, |x, y| (x * 5 + y * 3) % 4 < 2);
        }
        for width in [60, 61, 63, 64, 65, 67, 68, 127, 128, 129] {
            assert_round_trip(width, 40, |x, y| (x + y) % 17 < 3 || x % 64 > 61);
        }
    }

    #[test]
    fn long_runs_of_paper_survive() {
        // Rare dots bring the coder to its most confident state, in which it
        // takes many pixels at a time.
        assert_round_trip(3000, 200, |x, y| x == y * 13 % 2999);
        // Longer than a run can be.
        assert_round_trip(100_000, 3, |x, y| x == 70_000 || (x, y) == (99_999, 1));
        assert_round_trip(4 * MOST, 2, |x, _| x == 2 * MOST);
    }

    #[test]
    fn noise_survives() {
        // Noise exercises the carries and the stuffed bytes that text rarely
        // reaches.
        for seed in 1..20u64 {
            let noise = |x: usize, y: usize| {
                let mut z = (x as u64) << 32 ^ (y as u64) << 8 ^ seed;
                z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
                (z ^ z >> 31).is_multiple_of(seed)
            };
            assert_round_trip(131, 67, noise);
        }
    }
}
