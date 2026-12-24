//! Turns the frequencies of a plane into symbols.

use super::huffman::{BitWriter, Code, Histogram};
use super::quantize::Coefficient;

/// The frequencies of a plane, block after block.
pub(super) struct Component {
    /// Average of every block.
    pub(super) averages: Vec<i16>,
    /// The other frequencies of all the blocks, and where those of each end.
    pub(super) coefficients: Vec<Coefficient>,
    pub(super) ends: Vec<u32>,
}

/// Where symbols go: they are counted first, then written.
pub(super) trait Sink {
    /// A symbol, then the `count` low bits of `bits`.
    fn put(&mut self, symbol: u8, bits: u16, count: u8);
}

impl Sink for Histogram {
    #[inline(always)]
    fn put(&mut self, symbol: u8, _: u16, _: u8) {
        self[usize::from(symbol)] += 1;
    }
}

/// Writes symbols with their codes.
pub(super) struct Writer<'a, 'b> {
    codes: &'a [Code; 256],
    out: &'a mut BitWriter<'b>,
}

impl<'a, 'b> Writer<'a, 'b> {
    pub(super) fn new(codes: &'a [Code; 256], out: &'a mut BitWriter<'b>) -> Self {
        Self { codes, out }
    }
}

impl Sink for Writer<'_, '_> {
    #[inline(always)]
    fn put(&mut self, symbol: u8, bits: u16, count: u8) {
        let code = self.codes[usize::from(symbol)];
        let bits = u32::from(code.bits) << count | u32::from(bits);
        self.out.push(bits, code.length + u32::from(count));
    }
}

/// Symbol for sixteen zeros.
const ZEROS: u8 = 0xF0;

impl Component {
    /// The averages alone.
    pub(super) fn put_averages(&self, sink: &mut impl Sink) {
        let mut previous = 0;
        for &average in &self.averages {
            put_average(average - previous, sink);
            previous = average;
        }
    }

    /// The other frequencies, from place `first` to `last`. Blocks with
    /// nothing left are counted together.
    pub(super) fn put_band(&self, first: u8, last: u8, sink: &mut impl Sink) {
        let mut ended = 0;
        let mut start = 0;
        for &end in &self.ends {
            let end = end as usize;
            let mut previous = first - 1;
            for &coefficient in &self.coefficients[start..end] {
                if (first..=last).contains(&coefficient.place) {
                    if ended > 0 {
                        put_ended(ended, sink);
                        ended = 0;
                    }
                    put_coefficient(coefficient, previous, sink);
                    previous = coefficient.place;
                }
            }
            start = end;
            if previous < last {
                ended += 1;
                if ended == i16::MAX as u16 {
                    put_ended(ended, sink);
                    ended = 0;
                }
            }
        }
        if ended > 0 {
            put_ended(ended, sink);
        }
    }

    /// Everything, one block after the other.
    pub(super) fn put_blocks(
        &self,
        averages: &[Code; 256],
        bands: &[Code; 256],
        out: &mut BitWriter,
    ) {
        let mut previous_average = 0;
        let mut start = 0;
        for (&average, &end) in self.averages.iter().zip(&self.ends) {
            let end = end as usize;
            put_average(average - previous_average, &mut Writer::new(averages, out));
            previous_average = average;
            let mut sink = Writer::new(bands, out);
            let mut previous = 0;
            for &coefficient in &self.coefficients[start..end] {
                put_coefficient(coefficient, previous, &mut sink);
                previous = coefficient.place;
            }
            start = end;
            if previous < 63 {
                sink.put(0, 0, 0);
            }
        }
    }

    /// The symbols other than averages that `put_blocks` writes, given those
    /// of `put_band` for all places.
    pub(super) fn block_histogram(&self, band: &Histogram) -> Histogram {
        let mut histogram = *band;
        for ended in histogram.iter_mut().step_by(16).take(15) {
            *ended = 0;
        }
        let full = self.coefficients.iter().filter(|c| c.place == 63).count();
        histogram[0] = (self.ends.len() - full) as u32;
        histogram
    }
}

/// How a level is written: its low bits, and how many.
#[inline(always)]
fn bits_of(level: i16) -> (u16, u8) {
    let count = 16 - level.unsigned_abs().leading_zeros();
    // Negative levels are written less one.
    let bits = (level + (level >> 15)) as u16 & ((1 << count) - 1);
    (bits, count as u8)
}

#[inline(always)]
fn put_average(difference: i16, sink: &mut impl Sink) {
    let (bits, count) = bits_of(difference);
    sink.put(count, bits, count);
}

/// A coefficient, and the zeros since the previous one.
#[inline(always)]
fn put_coefficient(coefficient: Coefficient, previous: u8, sink: &mut impl Sink) {
    let mut zeros = coefficient.place - previous - 1;
    while zeros > 15 {
        sink.put(ZEROS, 0, 0);
        zeros -= 16;
    }
    let (bits, count) = bits_of(coefficient.level);
    sink.put(zeros << 4 | count, bits, count);
}

/// Several blocks with nothing left.
fn put_ended(blocks: u16, sink: &mut impl Sink) {
    let count = 15 - blocks.leading_zeros() as u8;
    sink.put(count << 4, blocks & ((1 << count) - 1), count);
}

/// Number of bits that follow the code of a symbol.
pub(super) fn bits_after(symbol: u8) -> usize {
    usize::from(match symbol {
        ZEROS => 0,
        // Ended blocks.
        _ if symbol & 15 == 0 => symbol >> 4,
        _ => symbol & 15,
    })
}
