//! Rows of a one-bit image, laid out so that the pixels around any other are
//! read at once, and a way to walk the few pixels of a row that matter.

use super::bitmap::Bitmap;

/// Five rows, the current one in the middle, in a form that gives the five
/// pixels around any other at once.
pub(super) struct Views {
    /// For each row, 64 pixels from the second before each multiple of 32.
    rows: [Vec<u64>; 5],
}

impl Views {
    /// Views of the rows that come before the first one.
    pub(super) fn new(ink: &Bitmap) -> Self {
        let blank = || vec![0; ink.width().div_ceil(64) * 2];
        let mut rows = [blank(), blank(), blank(), blank(), blank()];
        for (y, row) in rows[3..].iter_mut().enumerate() {
            view(ink, y, row);
        }
        Self { rows }
    }

    /// Read row `y`, the third after the current one.
    pub(super) fn move_down(&mut self, ink: &Bitmap, y: usize) {
        self.rows.rotate_left(1);
        view(ink, y, &mut self.rows[4]);
    }

    /// Five pixels of each row, from the second before `x`.
    #[inline(always)]
    pub(super) fn around(&self, x: usize) -> [usize; 5] {
        let [a, b, c, d, e] = &self.rows;
        [a, b, c, d, e].map(|row| (row[x / 32] << (x % 32) >> 59) as usize)
    }

    /// Turn over pixel `x` of the current row.
    pub(super) fn flip(&mut self, x: usize) {
        let row = &mut self.rows[2];
        row[x / 32] ^= 1 << (61 - x % 32);
        // The views overlap.
        if x % 32 < 30 && x >= 32 {
            row[x / 32 - 1] ^= 1 << (29 - x % 32);
        }
        if x % 32 >= 30
            && let Some(view) = row.get_mut(x / 32 + 1)
        {
            *view ^= 1 << (93 - x % 32);
        }
    }
}

/// See [`Views::rows`]. A row past the end is blank.
fn view(ink: &Bitmap, y: usize, out: &mut [u64]) {
    if y >= ink.height() {
        out.fill(0);
        return;
    }
    let mut before = 0;
    let mut words = ink.row(y).iter().copied().peekable();
    for views in out.chunks_exact_mut(2) {
        let word = words.next().unwrap_or(0);
        let after = words.peek().copied().unwrap_or(0);
        views[0] = before << 62 | word >> 2;
        views[1] = word << 30 | after >> 34;
        before = word;
    }
}

/// Three rows, the current one in the middle, with a blank word on each side.
pub(super) struct Sides([Vec<u64>; 3]);

impl Sides {
    /// The rows that come before the first one.
    pub(super) fn new(ink: &Bitmap) -> Self {
        let blank = || vec![0; ink.width().div_ceil(64) + 2];
        let mut sides = Self([blank(), blank(), blank()]);
        sides.move_down(ink, 0);
        sides
    }

    /// Read row `y`, the second after the current one.
    pub(super) fn move_down(&mut self, ink: &Bitmap, y: usize) {
        self.0.rotate_left(1);
        let row = &mut self.0[2];
        match y < ink.height() {
            true => row[1..=ink.row(y).len()].copy_from_slice(ink.row(y)),
            false => row.fill(0),
        }
    }

    /// The pixels that stick out: ink with at most two sides against ink,
    /// paper with at least two. The others would never change.
    ///
    /// Looking for them before anything changes in the row or below it is also
    /// what keeps changes on the scanned outline: of the two sides that differ
    /// from such a pixel, only the one above can have changed.
    pub(super) fn find_sticking_out(&self, found: &mut [u64]) {
        let count = found.len();
        let [above, row, below] = self.0.each_ref().map(|row| &row[..count + 2]);
        for i in 0..count {
            let ink = row[i + 1];
            let left = ink >> 1 | row[i] << 63;
            let right = ink << 1 | row[i + 2] >> 63;
            let (beside, one_beside) = (left & right, left | right);
            let (over, one_over) = (above[i + 1] & below[i + 1], above[i + 1] | below[i + 1]);
            let two = beside | over | one_beside & one_over;
            let three = beside & one_over | over & one_beside;
            found[i] = ink & !three | !ink & two;
        }
    }

    /// Three pixels of each row, the middle one being `x`.
    pub(super) fn around(&self, x: usize) -> [u64; 3] {
        let (word, shift) = (x.div_ceil(64), (x + 63) % 64);
        let pixels = |row: &Vec<u64>| row[word] << shift | row[word + 1] >> 1 >> (63 - shift);
        self.0.each_ref().map(|row| pixels(row) >> 61)
    }

    /// Turn over a pixel of the current row.
    pub(super) fn flip(&mut self, word: usize, bit: u64) {
        self.0[1][word + 1] ^= bit;
    }
}

/// The pixels found in a row, one by one.
pub(super) struct List {
    words: Vec<u32>,
    pixels: Vec<u32>,
}

impl List {
    /// Pixels written at least for each word that holds some. Few hold more,
    /// and that spares the processor from guessing how many there are.
    const USUAL: usize = 8;

    /// For rows of so many words.
    pub(super) fn new(words: usize) -> Self {
        Self {
            words: vec![0; words],
            pixels: vec![0; words * 64 + Self::USUAL],
        }
    }

    pub(super) fn fill(&mut self, found: &[u64]) -> &[u32] {
        let mut count = 0;
        for (i, &word) in found.iter().enumerate() {
            self.words[count] = i as u32;
            count += usize::from(word != 0);
        }
        let words = &self.words[..count];
        count = 0;
        for &i in words {
            let mut left = found[i as usize];
            let more = left.count_ones() as usize;
            for pixel in &mut self.pixels[count..][..more.max(Self::USUAL)] {
                let x = left.leading_zeros();
                *pixel = i * 64 + x;
                left &= !(1 << 63 >> (x & 63));
            }
            count += more;
        }
        &self.pixels[..count]
    }
}
