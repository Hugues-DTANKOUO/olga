//! Parts of the rows of a bitmap, whose first pixel is the highest bit.

use std::ops::Range;

/// One to 64 pixels of a row, the last one in the lowest bit.
pub(super) fn bits(row: &[u64], pixels: Range<usize>) -> u64 {
    let (word, shift) = (pixels.start / 64, pixels.start % 64);
    let next = row.get(word + 1).copied().unwrap_or(0);
    // In two steps, since none may be of 64.
    let bits = row[word] << shift | next >> 1 >> (63 - shift);
    bits >> (64 - pixels.len())
}

/// Call `see` with each pixel of ink of a row, in order.
#[inline(always)]
pub(super) fn each_pixel(row: impl Iterator<Item = u64>, mut see: impl FnMut(usize)) {
    for (i, mut word) in row.enumerate() {
        while word != 0 {
            let pixel = word.leading_zeros() as usize;
            word ^= 1 << (63 - pixel);
            see(i * 64 + pixel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_are_read_across_words() {
        let row = [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210];
        let pixel = |x: usize| row[x / 64] >> (63 - x % 64) & 1;
        for start in 0..128 {
            for end in start + 1..=128.min(start + 64) {
                let expected = (start..end).fold(0, |bits, x| bits << 1 | pixel(x));
                assert_eq!(bits(&row, start..end), expected, "{start}..{end}");
            }
        }
        let mut seen = Vec::new();
        each_pixel(row.into_iter(), |x| seen.push(x));
        assert!(seen.into_iter().eq((0..128).filter(|&x| pixel(x) == 1)));
    }
}
