//! The arithmetic coder of JBIG2 (ITU-T T.88, annex E), called MQ.
//!
//! It learns how likely ink is in each context, and spends the less on a
//! pixel the more likely it was.
//!
//! The message is one long binary number, of which every pixel narrows the
//! interval. The standard writes it byte by byte, and mixes in the bits it
//! stuffs after the bytes 0xFF. Here the number is computed first and stuffed
//! at the end: that leaves little to do for each pixel, and carries are
//! ordinary carries.

use std::hint::select_unpredictable;

/// A pixel in the lowest bit, its context in the 16 above it.
pub(super) type Symbol = u32;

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

/// A [`State`] in one number: the probability of the unlikely symbol in the 16
/// high bits, the number of the state in the low ones. The likely symbol is
/// the lowest bit of this number.
type Estimate = u32;

/// The estimates that follow a likely and an unlikely symbol. There are more
/// than there are states, so that seven bits are always a valid index.
const NEXT: [[Estimate; 2]; 128] = {
    const fn estimate(state: u8, symbol: u8) -> Estimate {
        STATES[state as usize].probability << 16 | (state * 2 + symbol) as u32
    }
    let mut next = [[estimate(0, 0); 2]; 128];
    let mut i = 0;
    while i < 2 * STATES.len() {
        let state = &STATES[i / 2];
        let symbol = i as u8 % 2;
        next[i] = [
            estimate(state.likely, symbol),
            estimate(state.unlikely, symbol ^ state.switch as u8),
        ];
        i += 1;
    }
    next
};

/// The interval the message lies in.
#[derive(Clone, Copy)]
struct Interval {
    /// Its width, from 0x8000 to 0xFFFF between two symbols.
    width: u32,
    /// Its lower end: the bits not written yet.
    low: u64,
    /// How many bits of `low` are above the 16 that `width` can still change.
    settled: u32,
}

/// The MQ coder of annex E.
pub(super) struct ArithmeticCoder {
    interval: Interval,
    /// Estimate of each context.
    contexts: Box<[Estimate; 1 << 16]>,
    number: Number,
}

impl ArithmeticCoder {
    pub(super) fn new() -> Self {
        Self {
            interval: Interval {
                width: 0x8000,
                low: 0,
                settled: 0,
            },
            contexts: Box::new([STATES[0].probability << 16; 1 << 16]),
            number: Number(Vec::new()),
        }
    }

    #[inline(always)]
    pub(super) fn encode(&mut self, symbols: impl Iterator<Item = Symbol>) {
        // A copy stays in registers during the loop.
        let mut interval = self.interval;
        for symbol in symbols {
            let estimate = &mut self.contexts[(symbol >> 1 & 0xFFFF) as usize];
            let unlikely = *estimate >> 16;
            let rest = interval.width - unlikely;
            // Three cases rather than two: a processor guesses each of these
            // tests better than it would guess both together.
            if (*estimate ^ symbol) & 1 != 0 {
                interval = interval.narrow::<true>(estimate, &mut self.number);
            } else if rest < 0x8000 {
                interval = interval.narrow::<false>(estimate, &mut self.number);
            } else {
                interval.width = rest;
                interval.low += u64::from(unlikely);
            }
        }
        self.interval = interval;
    }

    /// Code the same symbol many times.
    #[inline(always)]
    pub(super) fn repeat(&mut self, symbol: Symbol, count: usize) {
        // While the interval stays large enough, all a likely symbol does is
        // to leave a part of it: most often all are coded at once.
        let estimate = self.contexts[(symbol >> 1 & 0xFFFF) as usize];
        let unlikely = u64::from(estimate >> 16) * count as u64;
        let slack = u64::from(self.interval.width - 0x8000);
        if (estimate ^ symbol) & 1 == 0 && count < 0x8000 && unlikely <= slack {
            self.interval.width -= unlikely as u32;
            self.interval.low += unlikely;
        } else {
            self.repeat_with_care(symbol, count);
        }
    }

    #[inline(never)]
    fn repeat_with_care(&mut self, symbol: Symbol, mut count: usize) {
        let estimate = &mut self.contexts[(symbol >> 1 & 0xFFFF) as usize];
        let mut interval = self.interval;
        while count > 0 {
            if (*estimate ^ symbol) & 1 != 0 {
                interval = interval.narrow::<true>(estimate, &mut self.number);
                count -= 1;
                continue;
            }
            let unlikely = *estimate >> 16;
            let quick = ((interval.width - 0x8000) / unlikely) as usize;
            let quick = quick.min(count);
            interval.width -= unlikely * quick as u32;
            interval.low += u64::from(unlikely * quick as u32);
            count -= quick;
            if count > 0 {
                interval = interval.narrow::<false>(estimate, &mut self.number);
                count -= 1;
            }
        }
        self.interval = interval;
    }

    pub(super) fn finish(mut self) -> Vec<u8> {
        let Interval {
            width,
            low,
            settled,
        } = self.interval;
        // Of the numbers of the interval, one that ends with bits set: the
        // decoder reads such bits past the end.
        let mut end = low | 0x7FFF;
        if end >= low + u64::from(width) {
            end -= 0x8000;
        }
        // Only the first of these 16 bits is needed: ones follow. The standard
        // writes at least six, and some readers complain about a byte more.
        let bits = self.number.0.len() * 32 + settled as usize + 6;
        let end = end << (32 - settled);
        self.number.push(end >> 16);
        self.number.push(end << 16 & 0xFFFF_0000);
        self.number.stuffed(bits)
    }
}

impl Interval {
    /// Keep the part of a symbol after which the interval is too small, double
    /// it until it is large enough again, and learn from the symbol.
    #[inline(always)]
    fn narrow<const UNLIKELY: bool>(self, estimate: &mut Estimate, number: &mut Number) -> Self {
        let part = *estimate >> 16;
        *estimate = NEXT[(*estimate & 0x7F) as usize][usize::from(UNLIKELY)];
        let rest = self.width - part;
        // The larger part of the interval goes to the likely symbol.
        let upper = (rest < part) == UNLIKELY;
        let low = self.low + u64::from(select_unpredictable(upper, part, 0));
        let width = select_unpredictable(upper, rest, part);
        let shift = width.leading_zeros() - 16;
        let next = Self {
            width: width << shift,
            low: low << shift,
            settled: self.settled + shift,
        };
        if next.settled < 32 {
            return next;
        }
        let kept = next.settled - 16;
        number.push(next.low >> kept);
        Self {
            low: next.low & ((1 << kept) - 1),
            settled: next.settled - 32,
            ..next
        }
    }
}

/// The digits of the message, 32 bits at a time.
struct Number(Vec<u32>);

impl Number {
    /// Append 32 bits. The one above them is a carry.
    #[inline(never)]
    fn push(&mut self, bits: u64) {
        if bits >> 32 != 0 {
            self.carry();
        }
        self.0.push(bits as u32);
    }

    fn carry(&mut self) {
        for digits in self.0.iter_mut().rev() {
            *digits = digits.wrapping_add(1);
            if *digits != 0 {
                break;
            }
        }
    }

    /// The first `bits` bits as the standard stores them: without the very
    /// first, always 0, with a 0 stuffed after every byte 0xFF, and the
    /// marker of the end.
    fn stuffed(&self, bits: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(bits / 8 + bits / 512 + 8);
        let mut digits = self.0.iter();
        let (mut waiting, mut count) = (0u64, 0);
        let mut left = bits - 1;
        let mut last = 0;
        waiting |= u64::from(digits.next().copied().unwrap_or(0));
        count += 31;
        while left > 0 {
            if count < 8 {
                waiting = waiting << 32 | u64::from(digits.next().copied().unwrap_or(0));
                count += 32;
            }
            let taken = if last == 0xFF { 7 } else { 8 };
            count -= taken;
            last = (waiting >> count) as u8 & (0xFF >> (8 - taken));
            out.push(last);
            left = left.saturating_sub(taken);
        }
        if last == 0xFF {
            out.pop();
        }
        out.extend([0xFF, 0xAC]);
        out
    }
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
    fn repeating_a_symbol_is_coding_it_many_times() {
        // From one time to thousands, with an unlikely symbol now and then, so
        // that they meet every state.
        let mut noise = 1u32;
        let mut long = ArithmeticCoder::new();
        let mut short = ArithmeticCoder::new();
        for i in 0..3000 {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let count = ((noise >> 17) >> (i % 15)) as usize;
            let symbol = (noise >> 8 & 3) << 1 | u32::from(noise >> 12 & 63 == 0);
            long.repeat(symbol, count);
            short.encode(std::iter::repeat_n(symbol, count));
        }
        assert!(long.finish() == short.finish());
    }

    #[test]
    fn a_carry_goes_as_far_as_it_must() {
        let mut number = Number(vec![0x1234_5678, u32::MAX, u32::MAX]);
        number.push(1 << 32 | 7);
        assert_eq!(number.0, [0x1234_5679, 0, 0, 7]);
    }

    #[test]
    fn a_zero_is_stuffed_after_every_full_byte() {
        // The first bit is left out: what follows is 0xFF, then 0x80 of which
        // the seven bits after the stuffed one are 0x40.
        let number = Number(vec![0x7FC0_0000]);
        assert_eq!(number.stuffed(17), [0xFF, 0x40, 0x00, 0xFF, 0xAC]);
    }
}
