//! Variable-length codes and the bits they are written with.

/// How often each symbol is used.
pub(super) type Histogram = [u32; 256];

/// A code, in the low bits.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Code {
    pub(super) bits: u16,
    pub(super) length: u32,
}

/// The shortest codes for a histogram.
pub(super) struct Codes {
    /// Number of codes of each length, from 1 to 16 bits.
    counts: [u8; 16],
    /// Symbols from the shortest code to the longest.
    symbols: Vec<u8>,
}

impl Codes {
    pub(super) fn new(histogram: &Histogram) -> Self {
        let mut leaves: Vec<(u32, u8)> = (0..=255)
            .zip(histogram)
            .filter(|&(_, &uses)| uses > 0)
            .map(|(symbol, &uses)| (uses, symbol))
            .collect();
        leaves.sort_unstable();
        // Number of codes of each length. One more leaf, the rarest, takes
        // the code made of ones only, which JPEG forbids.
        let mut counts = [0usize; 257];
        let depths = depths(&leaves);
        for &depth in &depths {
            counts[usize::from(depth)] += 1;
        }
        // Codes of more than 16 bits: hang a pair of them higher.
        for length in (17..257).rev() {
            while counts[length] > 0 {
                let mut room = length - 2;
                while counts[room] == 0 {
                    room -= 1;
                }
                counts[length] -= 2;
                counts[length - 1] += 1;
                counts[room + 1] += 2;
                counts[room] -= 1;
            }
        }
        if let Some(longest) = counts.iter().rposition(|&count| count > 0) {
            counts[longest] -= 1;
        }
        Self {
            counts: std::array::from_fn(|i| counts[i + 1] as u8),
            symbols: leaves.iter().rev().map(|&(_, symbol)| symbol).collect(),
        }
    }

    /// Every symbol, with the length of its code.
    pub(super) fn lengths(&self) -> impl Iterator<Item = (u8, u32)> {
        let lengths = (1..)
            .zip(self.counts)
            .flat_map(|(length, count)| std::iter::repeat_n(length, usize::from(count)));
        self.symbols.iter().copied().zip(lengths)
    }

    /// The code of every symbol.
    pub(super) fn assign(&self) -> [Code; 256] {
        let mut codes = [Code::default(); 256];
        let (mut next, mut previous) = (0u32, 0);
        for (symbol, length) in self.lengths() {
            next <<= length - previous;
            previous = length;
            codes[usize::from(symbol)] = Code {
                bits: next as u16,
                length,
            };
            next += 1;
        }
        codes
    }

    /// Bytes that [`Self::write_table`] adds.
    pub(super) fn table_size(&self) -> usize {
        1 + self.counts.len() + self.symbols.len()
    }

    /// The codes as a JPEG file lists them, after a byte that names them.
    pub(super) fn write_table(&self, name: u8, out: &mut Vec<u8>) {
        out.push(name);
        out.extend(self.counts);
        out.extend(&self.symbols);
    }
}

/// Depth of every leaf, and of one more of no weight, in a Huffman tree.
/// Leaves come sorted by weight.
fn depths(leaves: &[(u32, u8)]) -> Vec<u16> {
    let count = leaves.len() + 1;
    let mut weights: Vec<u64> = Vec::with_capacity(2 * count);
    weights.push(0);
    weights.extend(leaves.iter().map(|&(uses, _)| u64::from(uses)));
    let mut parents = vec![0; 2 * count];
    // Nodes are made in order of weight: the lightest is the next leaf or the
    // next node.
    let (mut leaf, mut node) = (0, count);
    while weights.len() < 2 * count - 1 {
        let mut weight = 0;
        for _ in 0..2 {
            let is_leaf = leaf < count && (node >= weights.len() || weights[leaf] <= weights[node]);
            let next = if is_leaf { &mut leaf } else { &mut node };
            weight += weights[*next];
            parents[*next] = weights.len();
            *next += 1;
        }
        weights.push(weight);
    }
    let mut depths = vec![0u16; weights.len()];
    for i in (0..weights.len() - 1).rev() {
        depths[i] = depths[parents[i]] + 1;
    }
    depths.truncate(count);
    // A lone leaf is the root, but a code has at least one bit.
    if count == 1 {
        depths[0] = 1;
    }
    depths
}

/// Writes bits, the first one in the highest place.
pub(super) struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    bits: u64,
    count: u32,
}

impl<'a> BitWriter<'a> {
    pub(super) fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            bits: 0,
            count: 0,
        }
    }

    /// Add the `count` low bits of `bits`, 32 at most.
    #[inline(always)]
    pub(super) fn push(&mut self, bits: u32, count: u32) {
        self.bits = self.bits << count | u64::from(bits);
        self.count += count;
        if self.count >= 32 {
            self.count -= 32;
            self.flush((self.bits >> self.count) as u32);
        }
    }

    #[inline(always)]
    fn flush(&mut self, word: u32) {
        // A byte of ones would start a marker: a zero follows it.
        if word & !word.wrapping_add(0x0101_0101) & 0x8080_8080 == 0 {
            self.out.extend(word.to_be_bytes());
        } else {
            for byte in word.to_be_bytes() {
                self.byte(byte);
            }
        }
    }

    fn byte(&mut self, byte: u8) {
        self.out.push(byte);
        if byte == 0xFF {
            self.out.push(0);
        }
    }

    /// Fill the last byte with ones.
    pub(super) fn finish(mut self) {
        let padding = self.count.next_multiple_of(8) - self.count;
        self.bits = self.bits << padding | ((1 << padding) - 1);
        self.count += padding;
        while self.count > 0 {
            self.count -= 8;
            self.byte((self.bits >> self.count) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_stay_within_sixteen_bits_and_apart() {
        // Each symbol as frequent as the two before: the deepest of trees.
        let mut histogram = [0; 256];
        (histogram[0], histogram[1]) = (1, 1);
        for symbol in 2..40 {
            histogram[symbol] = histogram[symbol - 1] + histogram[symbol - 2];
        }
        // And one where all symbols are in use.
        for histogram in [histogram, [1; 256]] {
            let codes = Codes::new(&histogram).assign();
            let used: Vec<Code> = (0..256)
                .filter(|&symbol| histogram[symbol] > 0)
                .map(|symbol| codes[symbol])
                .collect();
            for (i, a) in used.iter().enumerate() {
                assert!((1..=16).contains(&a.length));
                assert_ne!(u32::from(a.bits), (1 << a.length) - 1);
                for b in used[..i].iter().filter(|b| b.length <= a.length) {
                    assert_ne!(a.bits >> (a.length - b.length), b.bits);
                }
            }
        }
    }

    #[test]
    fn frequent_symbols_have_short_codes() {
        let mut histogram = [0; 256];
        for (symbol, uses) in [(3, 1), (7, 100), (9, 10), (200, 30)] {
            histogram[symbol] = uses;
        }
        let codes = Codes::new(&histogram);
        let lengths: Vec<_> = codes.lengths().collect();
        assert_eq!(lengths, [(7, 1), (200, 2), (9, 3), (3, 4)]);
        assert_eq!(codes.table_size(), 21);
    }

    #[test]
    fn bytes_of_ones_are_followed_by_a_zero() {
        let mut out = Vec::new();
        let mut bits = BitWriter::new(&mut out);
        bits.push(0x12FF_34FF, 32);
        bits.push(0xFF01, 16);
        bits.push(0, 3);
        bits.finish();
        assert_eq!(out, [0x12, 0xFF, 0, 0x34, 0xFF, 0, 0xFF, 0, 0x01, 0x1F]);
    }
}
