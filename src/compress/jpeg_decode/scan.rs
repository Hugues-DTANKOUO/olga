//! The coded pixels: bytes, then bits, then blocks of coefficients.

use super::header::Tables;
use super::huffman::END;

/// Zeros after the last coded byte, so that whole words can be read there.
const PADDING: usize = 16;

/// The coded bytes of a scan, free of markers and of the zeros that protect
/// 0xFF bytes.
pub(super) struct Bytes {
    bytes: Vec<u8>,
    /// Where the data stops before each restart, and at the end.
    pub(super) stops: Vec<usize>,
}

impl Bytes {
    /// `None` unless the image stops exactly where this scan does and
    /// restarts are numbered in order.
    pub(super) fn read(mut data: &[u8]) -> Option<Self> {
        let mut bytes = vec![0; data.len() + PADDING];
        let mut stops = Vec::new();
        let mut length = 0;
        loop {
            let plain = copy_until_marker(data, &mut bytes[length..])?;
            length += plain;
            let (&[_, code], after) = data[plain..].split_first_chunk()?;
            data = after;
            match code {
                // The byte 0xFF itself, already copied.
                0 => length += 1,
                0xD0..=0xD7 if usize::from(code & 7) == stops.len() % 8 => stops.push(length),
                0xD9 => break,
                _ => return None,
            }
        }
        stops.push(length);
        bytes.truncate(length + PADDING);
        Some(Self { bytes, stops })
    }

    pub(super) fn bits(&self, start: usize) -> Bits<'_> {
        Bits {
            bytes: &self.bytes,
            position: start,
            word: 0,
            count: 0,
        }
    }
}

/// Copy bytes up to the first 0xFF, included, and return its position. What
/// comes next in `target` is anything.
fn copy_until_marker(source: &[u8], target: &mut [u8]) -> Option<usize> {
    const ONES: u64 = u64::from_ne_bytes([1; 8]);
    let (words, _) = source.as_chunks::<8>();
    let (targets, _) = target.as_chunks_mut::<8>();
    for (index, (word, target)) in words.iter().zip(targets).enumerate() {
        *target = *word;
        // A zero byte borrows from its highest bit. The first one is exact.
        let inverse = !u64::from_le_bytes(*word);
        let zeros = inverse.wrapping_sub(ONES) & !inverse & (ONES << 7);
        if zeros != 0 {
            return Some(index * 8 + zeros.trailing_zeros() as usize / 8);
        }
    }
    let start = words.len() * 8;
    let end = source[start..].iter().position(|&byte| byte == 0xFF)?;
    target[start..=start + end].copy_from_slice(&source[start..=start + end]);
    Some(start + end)
}

/// Reads bits, the first ones at the top of a word.
#[derive(Clone, Copy)]
pub(super) struct Bits<'a> {
    bytes: &'a [u8],
    position: usize,
    word: u64,
    /// How many bits of `word` are read; the ones below are right or zero.
    count: u32,
}

impl Bits<'_> {
    /// Have at least 56 bits in the word. `None` far past the end.
    #[inline(always)]
    fn fill(&mut self) -> Option<()> {
        let next = self.bytes.get(self.position..)?.first_chunk()?;
        self.word |= u64::from_be_bytes(*next) >> self.count;
        self.position += (63 - self.count as usize) >> 3;
        self.count |= 56;
        Some(())
    }

    #[inline(always)]
    fn skip(&mut self, bits: u32) {
        self.word <<= bits;
        self.count -= bits;
    }

    /// Give back the last bits read.
    #[cold]
    fn rewind(&mut self, bits: u32) -> Option<()> {
        let place = self.position * 8 - (self.count + bits) as usize;
        self.position = place / 8;
        (self.word, self.count) = (0, 0);
        self.fill()?;
        self.skip(place as u32 % 8);
        Some(())
    }

    /// Whether the data read so far ends in the byte before `stop`.
    pub(super) fn ends_at(&self, stop: usize) -> bool {
        (self.position * 8 - self.count as usize).div_ceil(8) == stop
    }
}

/// What the bits are for a unit where all blocks repeat the previous one, as
/// they do on blank paper. That is half of the units of a page.
pub(super) struct Repeat {
    pattern: u64,
    bits: u32,
}

impl Repeat {
    /// For units made of blocks that use these `tables`, in this order.
    pub(super) fn new<'a>(tables: impl Iterator<Item = &'a Tables<'a>>) -> Option<Self> {
        let mut unit = Self {
            pattern: 0,
            bits: 0,
        };
        for tables in tables {
            let (pattern, bits) = tables.dc.repeat()?;
            unit.pattern |= pattern >> unit.bits;
            unit.bits += bits;
            // What a reader always holds.
            if unit.bits > 56 {
                return None;
            }
        }
        Some(unit)
    }

    /// Skip a unit of this kind if it comes next.
    #[inline(always)]
    pub(super) fn skip(&self, bits: &mut Bits<'_>) -> Option<bool> {
        bits.fill()?;
        let found = (bits.word ^ self.pattern) >> (64 - self.bits) == 0;
        if found {
            bits.skip(self.bits);
        }
        Some(found)
    }
}

/// A block of coefficients, multiplied by their quantization steps.
pub(super) struct Block {
    /// In rows of increasing vertical frequency. The second half takes the
    /// zeros written past the end of a block.
    pub(super) values: [i16; 128],
    /// How many coefficients of the file may differ from zero.
    pub(super) count: usize,
    /// Sum of the magnitudes, which bounds the numbers in a transform.
    pub(super) magnitude: u32,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            values: [0; 128],
            count: 0,
            magnitude: 0,
        }
    }
}

/// Magnitude that blocks made from samples stay well below: about 8000, plus
/// what the coarsest quantizations add. It leaves room for sums in 32 bits.
const LIMIT: u32 = 0x3FFF;

/// Position in a block of each coefficient of the file, and then the spare
/// room, for positions that only damaged files reach.
pub(super) const POSITIONS: [u8; 256] = {
    let mut positions = [64; 256];
    let (mut row, mut column, mut index) = (0u8, 0u8, 0);
    while index < 64 {
        positions[index] = row * 8 + column;
        if (row + column) % 2 == 0 {
            if column == 7 {
                row += 1;
            } else {
                column += 1;
                row = row.saturating_sub(1);
            }
        } else if row == 7 {
            column += 1;
        } else {
            row += 1;
            column = column.saturating_sub(1);
        }
        index += 1;
    }
    positions
};

/// Read the first coefficient of a block, which gives its average. Tells
/// also whether the block stops there, as blank paper does.
///
/// `None` when the data makes no sense, or a number that no image gives.
#[inline(always)]
pub(super) fn read_average(
    bits: &mut Bits<'_>,
    tables: &Tables<'_>,
    previous: &mut i32,
) -> Option<(i16, bool)> {
    bits.fill()?;
    let entry = tables.dc.first(bits.word);
    let (magnitude, negative) = entry.value(bits.word);
    let change = magnitude as i32;
    *previous = previous.wrapping_add(if negative { -change } else { change });
    bits.skip(entry.bits());
    let average = i16::try_from(previous.wrapping_mul(tables.average_step())).ok()?;
    let ends = entry.advance() == END + 1;
    (entry.advance() == 1 || ends).then_some((average, ends))
}

/// Read the rest of a block into `block`, where all but the first value are
/// zero. `None` as above.
#[inline(always)]
pub(super) fn read_details(
    bits: &mut Bits<'_>,
    tables: &Tables<'_>,
    average: i16,
    block: &mut Block,
) -> Option<()> {
    block.values[0] = average;
    let mut local = *bits;
    let mut sum = u32::from(average.unsigned_abs());
    let mut next = 1;
    let mut read_value = |local: &mut Bits<'_>, next: &mut usize| {
        let entry = tables.ac.first(local.word);
        let place = tables.places[(*next + entry.zeros()) & 255];
        let (magnitude, negative) = entry.value(local.word);
        let magnitude = magnitude * (place >> 8);
        // At most 64 times 1023 times 65535: no overflow.
        sum += magnitude;
        let value = magnitude as i16;
        block.values[(place & 127) as usize] = if negative {
            value.wrapping_neg()
        } else {
            value
        };
        local.skip(entry.bits());
        *next += entry.advance();
    };
    // A value takes at most 26 bits: there are always enough for two.
    while next < 64 {
        local.fill()?;
        read_value(&mut local, &mut next);
        if next < 64 {
            read_value(&mut local, &mut next);
            if next < 64 && local.count > 25 {
                read_value(&mut local, &mut next);
            }
        }
    }
    if next == END + 64 {
        // A full block has no end mark: what looked like one is the start of
        // the next block.
        local.rewind(tables.ac.end_bits)?;
        next = 64;
    }
    block.count = if next == 64 {
        64
    } else {
        next.checked_sub(END)?
    };
    block.magnitude = sum;
    *bits = local;
    (block.count <= 64 && sum <= LIMIT).then_some(())
}
