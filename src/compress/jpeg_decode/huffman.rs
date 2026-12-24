//! Tables that turn the next bits of a scan into a coefficient at once.

/// Bits looked at together. Hardly any code is longer.
const WINDOW: u32 = 10;

/// What a block end adds to the position: more than any position.
pub(super) const END: usize = 128;

/// What the next bits of a scan say, packed in 32 bits: how many are taken
/// (6 bits), how far the next position is (8), the length of the code (5), how
/// many zeros come before the value (7) and what to shift out below it (6).
///
/// Zero stands for bits that no code matches in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Entry(u32);

impl Entry {
    /// Has no value and moves the position further than anything else can.
    const INVALID: Self = Self(1 | (END as u32 + 64) << 6 | 63 << 26);

    /// A code of `length` bits, and a value of `size` bits after `zeros` zeros.
    fn new(length: u32, size: u32, zeros: u32) -> Self {
        Self((length + size) | (zeros + 1) << 6 | length << 14 | zeros << 19 | (63 - size) << 26)
    }

    /// A code of `length` bits for the end of a block. It comes with a zero,
    /// meant for a place past the block.
    fn end(length: u32) -> Self {
        Self::new(length, 0, END as u32 - 1)
    }

    /// The bits taken by the code, the value, and the block end if there is one.
    #[inline(always)]
    pub(super) fn bits(self) -> u32 {
        self.0 & 63
    }

    /// Distance to the next position, with `END` if the block ends.
    #[inline(always)]
    pub(super) fn advance(self) -> usize {
        (self.0 >> 6 & 0xFF) as usize
    }

    #[inline(always)]
    pub(super) fn zeros(self) -> usize {
        (self.0 >> 19 & 0x7F) as usize
    }

    /// The value found after the code in `bits`: its magnitude, and whether it
    /// is negative.
    #[inline(always)]
    pub(super) fn value(self, bits: u64) -> (u32, bool) {
        let bits = bits << (self.0 >> 14 & 31);
        // Negative values start with a zero, and have all their bits inverted.
        let negative = bits as i64 >= 0;
        let bits = bits ^ !(bits as i64 >> 63) as u64;
        ((bits >> 1 >> (self.0 >> 26)) as u32, negative)
    }

    fn has_value(self) -> bool {
        self.0 >> 26 != 63
    }
}

pub(super) struct Table {
    window: Box<[Entry; 1 << WINDOW]>,
    /// The first 16 bits that belong to codes longer than the window, and what
    /// these and all the next ones say.
    long_start: usize,
    long: Vec<Entry>,
    /// Bits of the mark that ends a block.
    pub(super) end_bits: u32,
}

impl Table {
    /// Differences between the averages of successive blocks.
    pub(super) fn dc(counts: &[u8; 16], symbols: &[u8]) -> Option<Self> {
        let valid = symbols.iter().all(|&size| size <= 11);
        valid.then(|| Self::new(counts, symbols))?
    }

    /// Coefficients with the number of zeros before them.
    pub(super) fn ac(counts: &[u8; 16], symbols: &[u8]) -> Option<Self> {
        let valid = symbols.iter().all(|&symbol| match symbol & 15 {
            0 => matches!(symbol, 0x00 | 0xF0),
            size => size <= 10,
        });
        let mut table = valid.then(|| Self::new(counts, symbols))??;
        let entries = table.window.iter_mut().chain(&mut table.long);
        for entry in entries.filter(|entry| **entry != Entry(0)) {
            if entry.zeros() == 0 && !entry.has_value() {
                table.end_bits = entry.bits();
                *entry = Entry::end(table.end_bits);
            }
        }
        Some(table.followed_by_end_of(&table))
    }

    fn new(counts: &[u8; 16], symbols: &[u8]) -> Option<Self> {
        let mut window = Box::new([Entry(0); 1 << WINDOW]);
        let mut long = Vec::new();
        let mut long_start = 1 << 16;
        let mut symbols = symbols.iter();
        // The next code, as if all were 16 bits long.
        let mut code = 0;
        for (length, &count) in (1..).zip(counts) {
            for &symbol in symbols.by_ref().take(usize::from(count)) {
                let entry = Entry::new(length, u32::from(symbol & 15), u32::from(symbol >> 4));
                let next = code + (1 << (16 - length));
                if next > 1 << 16 {
                    return None;
                }
                if length <= WINDOW {
                    window[code >> (16 - WINDOW)..next >> (16 - WINDOW)].fill(entry);
                } else {
                    long_start = long_start.min(code);
                    long.resize(next - long_start, entry);
                }
                code = next;
            }
        }
        Some(Self {
            window,
            long_start,
            long,
            end_bits: 0,
        })
    }

    /// This table, reading the end of the block along with a value that comes
    /// just before it, where both fit in the window. `next` is the table of
    /// what follows.
    pub(super) fn followed_by_end_of(&self, next: &Self) -> Self {
        let mut window = self.window.clone();
        let mut ends = next.window.iter();
        if let Some(&end) = ends.find(|entry| entry.advance() == END) {
            for (index, entry) in window.iter_mut().enumerate() {
                let after = index << entry.bits() & ((1 << WINDOW) - 1);
                if next.window[after] == end
                    && *entry != Entry(0)
                    && entry.advance() < END
                    && entry.bits() + end.bits() <= WINDOW
                {
                    entry.0 += end.bits() | (END as u32) << 6;
                }
            }
        }
        Self {
            window,
            long_start: self.long_start,
            long: self.long.clone(),
            end_bits: self.end_bits,
        }
    }

    /// The bits, at the top of a word, and their number, for a block like the
    /// previous one that stops at once. This must be `followed_by_end_of`.
    pub(super) fn repeat(&self) -> Option<(u64, u32)> {
        let is_repeat = |entry: &Entry| entry.advance() > END && !entry.has_value();
        let index = self.window.iter().position(is_repeat)?;
        Some(((index as u64) << (64 - WINDOW), self.window[index].bits()))
    }

    /// The first symbol in `bits`, which holds at least 26 of them.
    #[inline(always)]
    pub(super) fn first(&self, bits: u64) -> Entry {
        let entry = self.window[(bits >> (64 - WINDOW)) as usize];
        if entry == Entry(0) {
            self.first_long(bits)
        } else {
            entry
        }
    }

    #[inline(never)]
    fn first_long(&self, bits: u64) -> Entry {
        let rank = ((bits >> 48) as usize).checked_sub(self.long_start);
        let entry = rank.and_then(|rank| self.long.get(rank));
        entry.copied().unwrap_or(Entry::INVALID)
    }
}
