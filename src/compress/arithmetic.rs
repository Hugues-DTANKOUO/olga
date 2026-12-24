//! The arithmetic coder of JBIG2 (ITU-T T.88, annex E), called MQ.
//!
//! It learns how likely ink is in each context, and spends the less on a
//! pixel the more likely it was.

use std::hint::select_unpredictable;

/// What the coder is given: equal pixels with the same context, in one
/// number. The lowest bit is the pixel, the 16 above it are the context, and
/// the 15 highest count the pixels.
pub(super) type Run = u32;

/// One pixel in a [`Run`], and as many as it can hold.
pub(super) const ONE: Run = 1 << 17;
pub(super) const MOST: usize = 0x7FFF;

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

/// A [`State`] with the likely symbol, which is the lowest bit of the numbers
/// of the states here.
#[derive(Clone, Copy)]
struct Step {
    probability: u16,
    likely: u8,
    unlikely: u8,
}

/// More of them than there are, so that seven bits are always a valid index.
const STEPS: [Step; 128] = {
    let unused = Step {
        probability: 1,
        likely: 0,
        unlikely: 0,
    };
    let mut steps = [unused; 128];
    let mut i = 0;
    while i < 2 * STATES.len() {
        let state = &STATES[i / 2];
        let symbol = i as u8 % 2;
        steps[i] = Step {
            probability: state.probability as u16,
            likely: state.likely * 2 + symbol,
            unlikely: state.unlikely * 2 + (symbol ^ state.switch as u8),
        };
        i += 1;
    }
    steps
};

/// The MQ coder of annex E, with the register names of the standard.
pub(super) struct ArithmeticCoder {
    a: u32,
    c: u32,
    ct: u32,
    /// Index in [`STEPS`] of each context.
    contexts: Box<[u8; 1 << 16]>,
    /// Output, after one placeholder byte that never reaches the stream.
    out: Vec<u8>,
}

impl ArithmeticCoder {
    pub(super) fn new() -> Self {
        Self {
            a: 0x8000,
            c: 0,
            ct: 12,
            contexts: Box::new([0; 1 << 16]),
            out: vec![0],
        }
    }

    pub(super) fn encode(&mut self, runs: &[Run]) {
        // Copies stay in registers during the loop.
        let (mut a, mut c, mut ct) = (self.a, self.c, self.ct);
        for &run in runs {
            let context = &mut self.contexts[(run >> 1 & 0xFFFF) as usize];
            let mut count = run >> 17;
            while count > 0 {
                let step = STEPS[usize::from(*context & 0x7F)];
                let q = u32::from(step.probability);
                let unlikely = run & 1 != u32::from(*context & 1);
                if !unlikely {
                    // While the interval stays large enough, all a likely
                    // symbol does is to leave a part of it: often the whole
                    // run is coded at once.
                    let rest = a.wrapping_sub(q * count) as i32;
                    if rest >= 0x8000 {
                        a = rest as u32;
                        c += q * count;
                        break;
                    }
                    if count > 1 {
                        let quick = (a - 0x8000) / q;
                        a -= q * quick;
                        c += q * quick;
                        count -= quick;
                    }
                }
                count -= 1;
                *context = select_unpredictable(unlikely, step.unlikely, step.likely);
                // The larger part of the interval goes to the likely symbol.
                a -= q;
                let upper = (a < q) == unlikely;
                c += select_unpredictable(upper, q, 0);
                a = select_unpredictable(upper, a, q);
                // Double the interval until it is large enough again.
                let mut shift = a.leading_zeros() - 16;
                a <<= shift;
                while shift >= ct {
                    shift -= ct;
                    (c, ct) = byte_out(c << ct, &mut self.out);
                }
                c <<= shift;
                ct -= shift;
            }
        }
        (self.a, self.c, self.ct) = (a, c, ct);
    }

    pub(super) fn finish(mut self) -> Vec<u8> {
        let mut c = self.c | 0xFFFF;
        if c >= self.c + self.a {
            c -= 0x8000;
        }
        let (c, ct) = byte_out(c << self.ct, &mut self.out);
        byte_out(c << ct, &mut self.out);
        if self.out.last() == Some(&0xFF) {
            self.out.pop();
        }
        self.out.extend([0xFF, 0xAC]);
        self.out.remove(0);
        self.out
    }
}

/// Move a byte out of the register `c`, with a stuffed bit after 0xFF so that
/// a later carry cannot ripple through it. Returns `c` and `ct`.
#[inline(never)]
fn byte_out(mut c: u32, out: &mut Vec<u8>) -> (u32, u32) {
    let mut last = 0xFF;
    if let Some(byte) = out.last_mut() {
        let carry = c >> 27 & u32::from(*byte != 0xFF);
        c -= carry << 27;
        *byte += carry as u8;
        last = *byte;
    }
    let ct = if last == 0xFF { 7 } else { 8 };
    let kept = 27 - ct;
    out.push((c >> kept) as u8);
    (c & ((1 << kept) - 1), ct)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The matching decoder (annex E.3), to prove what comes out is what went
    /// in without trusting the encoder.
    pub(in super::super) struct Decoder<'a> {
        data: &'a [u8],
        at: usize,
        a: u32,
        c: u32,
        ct: u32,
        contexts: Vec<(u8, u8)>,
    }

    impl<'a> Decoder<'a> {
        pub(in super::super) fn new(data: &'a [u8]) -> Self {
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

        pub(in super::super) fn decode(&mut self, context: usize) -> u8 {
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

    #[test]
    fn a_run_is_coded_as_its_pixels_one_by_one() {
        // Runs from one pixel to thousands, some of them interrupted by an
        // unlikely pixel, so that they meet every state.
        let mut noise = 1u32;
        let mut long = ArithmeticCoder::new();
        let mut short = ArithmeticCoder::new();
        for i in 0..3000 {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let count = (noise >> 17) >> (i % 15);
            let run = (noise >> 8 & 3) << 1 | u32::from(noise >> 12 & 63 == 0);
            long.encode(&[(count * ONE) | run]);
            for _ in 0..count {
                short.encode(&[ONE | run]);
            }
        }
        assert!(long.finish() == short.finish());
    }
}
