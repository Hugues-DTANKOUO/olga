//! JBIG2 encoder (ITU-T T.88) for one-bit images.
//!
//! Only the generic region is implemented: every pixel is predicted from its
//! neighbours and coded exactly. The other tool of the format, symbol
//! substitution, reuses one shape for all the letters that look alike. It
//! saves more and is known for silently turning a 6 into an 8, so it has no
//! place here.

/// A one-bit image, one byte per pixel: 1 is ink, 0 is paper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Bitmap {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) pixels: Vec<u8>,
}

/// Encode a bitmap as the content of a `JBIG2Decode` stream.
pub(super) fn encode(bitmap: &Bitmap) -> Vec<u8> {
    let data = encode_generic_region(bitmap);
    let (width, height) = (bitmap.width as u32, bitmap.height as u32);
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
    const TYPICAL: usize = 0x9B25;
    let width = bitmap.width;
    let blank = vec![0u8; width];
    let mut coder = ArithmeticCoder::new();
    let (mut above2, mut above) = (&blank[..], &blank[..]);
    let mut was_typical = false;

    for row in bitmap.pixels.chunks_exact(width) {
        let typical = row == above;
        coder.encode(TYPICAL, u8::from(typical != was_typical));
        was_typical = typical;
        if !typical {
            // Sliding windows over the pixels already coded: five on the
            // second row above, seven on the row above, four on this one.
            let at = |row: &[u8], x: usize| usize::from(row.get(x).copied().unwrap_or(0));
            let mut far = at(above2, 0) << 1 | at(above2, 1);
            let mut near = at(above, 0) << 2 | at(above, 1) << 1 | at(above, 2);
            let mut left = 0;
            for (x, &pixel) in row.iter().enumerate() {
                far = (far << 1 | at(above2, x + 2)) & 0x1F;
                near = (near << 1 | at(above, x + 3)) & 0x7F;
                coder.encode(far << 11 | near << 4 | left, pixel);
                left = (left << 1 | usize::from(pixel)) & 0xF;
            }
        }
        (above2, above) = (above, row);
    }
    coder.finish()
}

/// Probability estimate, and the states that follow a likely and an unlikely
/// symbol (table E.1).
struct State {
    probability: u32,
    likely: u8,
    unlikely: u8,
    switch: bool,
}

#[rustfmt::skip]
const STATES: [State; 47] = {
    const fn s(probability: u32, likely: u8, unlikely: u8, switch: u8) -> State {
        State { probability, likely, unlikely, switch: switch == 1 }
    }
    [
        s(0x5601, 1, 1, 1), s(0x3401, 2, 6, 0), s(0x1801, 3, 9, 0), s(0x0AC1, 4, 12, 0),
        s(0x0521, 5, 29, 0), s(0x0221, 38, 33, 0), s(0x5601, 7, 6, 1), s(0x5401, 8, 14, 0),
        s(0x4801, 9, 14, 0), s(0x3801, 10, 14, 0), s(0x3001, 11, 17, 0), s(0x2401, 12, 18, 0),
        s(0x1C01, 13, 20, 0), s(0x1601, 29, 21, 0), s(0x5601, 15, 14, 1), s(0x5401, 16, 14, 0),
        s(0x5101, 17, 15, 0), s(0x4801, 18, 16, 0), s(0x3801, 19, 17, 0), s(0x3401, 20, 18, 0),
        s(0x3001, 21, 19, 0), s(0x2801, 22, 19, 0), s(0x2401, 23, 20, 0), s(0x2201, 24, 21, 0),
        s(0x1C01, 25, 22, 0), s(0x1801, 26, 23, 0), s(0x1601, 27, 24, 0), s(0x1401, 28, 25, 0),
        s(0x1201, 29, 26, 0), s(0x1101, 30, 27, 0), s(0x0AC1, 31, 28, 0), s(0x09C1, 32, 29, 0),
        s(0x08A1, 33, 30, 0), s(0x0521, 34, 31, 0), s(0x0441, 35, 32, 0), s(0x02A1, 36, 33, 0),
        s(0x0221, 37, 34, 0), s(0x0141, 38, 35, 0), s(0x0111, 39, 36, 0), s(0x0085, 40, 37, 0),
        s(0x0049, 41, 38, 0), s(0x0025, 42, 39, 0), s(0x0015, 43, 40, 0), s(0x0009, 44, 41, 0),
        s(0x0005, 45, 42, 0), s(0x0001, 45, 43, 0), s(0x5601, 46, 46, 0),
    ]
};

/// The MQ coder of annex E, with the register names of the standard.
struct ArithmeticCoder {
    a: u32,
    c: u32,
    ct: u32,
    /// Index in [`STATES`] and likely symbol of each context.
    contexts: Vec<(u8, u8)>,
    /// Output, after one placeholder byte that never reaches the stream.
    out: Vec<u8>,
}

impl ArithmeticCoder {
    fn new() -> Self {
        Self {
            a: 0x8000,
            c: 0,
            ct: 12,
            contexts: vec![(0, 0); 1 << 16],
            out: vec![0],
        }
    }

    fn encode(&mut self, context: usize, symbol: u8) {
        let (index, likely) = &mut self.contexts[context];
        let state = &STATES[usize::from(*index)];
        let q = state.probability;
        self.a -= q;
        if symbol == *likely {
            if self.a & 0x8000 != 0 {
                self.c += q;
                return;
            }
            if self.a < q {
                self.a = q;
            } else {
                self.c += q;
            }
            *index = state.likely;
        } else {
            if self.a < q {
                self.c += q;
            } else {
                self.a = q;
            }
            if state.switch {
                *likely ^= 1;
            }
            *index = state.unlikely;
        }
        while self.a & 0x8000 == 0 {
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
            if self.ct == 0 {
                self.byte_out();
            }
        }
    }

    /// Move a byte out of the register, with a stuffed bit after 0xFF so that
    /// a later carry cannot ripple through it.
    fn byte_out(&mut self) {
        let last = self.out.len() - 1;
        if self.out[last] != 0xFF && self.c >= 0x800_0000 {
            self.out[last] += 1;
            self.c &= 0x7FF_FFFF;
        }
        if self.out[last] == 0xFF {
            self.out.push((self.c >> 20) as u8);
            self.c &= 0xF_FFFF;
            self.ct = 7;
        } else {
            self.out.push((self.c >> 19) as u8);
            self.c &= 0x7_FFFF;
            self.ct = 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let upper = self.c + self.a;
        self.c |= 0xFFFF;
        if self.c >= upper {
            self.c -= 0x8000;
        }
        for _ in 0..2 {
            self.c <<= self.ct;
            self.byte_out();
        }
        if self.out.last() == Some(&0xFF) {
            self.out.pop();
        }
        self.out.extend([0xFF, 0xAC]);
        self.out.remove(0);
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The matching decoder (annex E.3), to prove what comes out is what went
    /// in without trusting the encoder.
    struct Decoder<'a> {
        data: &'a [u8],
        at: usize,
        a: u32,
        c: u32,
        ct: u32,
        contexts: Vec<(u8, u8)>,
    }

    impl<'a> Decoder<'a> {
        fn new(data: &'a [u8]) -> Self {
            let mut decoder = Self {
                data,
                at: 0,
                a: 0x8000,
                c: u32::from(data[0]) << 16,
                ct: 0,
                contexts: vec![(0, 0); 1 << 16],
            };
            decoder.byte_in();
            decoder.c <<= 7;
            decoder.ct -= 7;
            decoder
        }

        fn byte(&self, at: usize) -> u32 {
            self.data.get(at).map_or(0xFF, |&b| u32::from(b))
        }

        fn byte_in(&mut self) {
            if self.byte(self.at) == 0xFF {
                if self.byte(self.at + 1) > 0x8F {
                    self.c += 0xFF00;
                    self.ct = 8;
                } else {
                    self.at += 1;
                    self.c += self.byte(self.at) << 9;
                    self.ct = 7;
                }
            } else {
                self.at += 1;
                self.c += self.byte(self.at) << 8;
                self.ct = 8;
            }
        }

        fn decode(&mut self, context: usize) -> u8 {
            let (index, likely) = &mut self.contexts[context];
            let state = &STATES[usize::from(*index)];
            self.a -= state.probability;
            let in_lower = self.c >> 16 < state.probability;
            if !in_lower {
                self.c -= state.probability << 16;
                if self.a & 0x8000 != 0 {
                    return *likely;
                }
            }
            let is_likely = in_lower == (self.a < state.probability);
            if in_lower {
                self.a = state.probability;
            }
            let symbol = if is_likely {
                *index = state.likely;
                *likely
            } else {
                let symbol = 1 - *likely;
                if state.switch {
                    *likely = symbol;
                }
                *index = state.unlikely;
                symbol
            };
            while self.a & 0x8000 == 0 {
                if self.ct == 0 {
                    self.byte_in();
                }
                self.a <<= 1;
                self.c <<= 1;
                self.ct -= 1;
            }
            symbol
        }
    }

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
        let bitmap = Bitmap {
            width,
            height,
            pixels: (0..width * height)
                .map(|i| u8::from(ink(i % width, i / width)))
                .collect(),
        };
        let stream = encode(&bitmap);
        assert!(stream.ends_with(&[0xFF, 0xAC]));
        assert!(
            decode(&stream[11 + 19 + 11 + 26..], width, height) == bitmap.pixels,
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
