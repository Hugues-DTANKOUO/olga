//! Forward cosine transform of 8×8 blocks.

/// Eight rows, or eight columns, of eight values.
pub(super) type Block = [[i16; 8]; 8];

/// How much larger than the true ones the frequencies of [`transform`] are,
/// in one direction, for samples given at twice their value.
///
/// This transform (Arai, Agui and Nakajima, 1988) needs only five
/// multiplications because it leaves each frequency with a scale of its own,
/// that the quantizer divides out at no cost.
pub(super) const SCALE: [f64; 8] = {
    /// √2 cos(kπ / 16), and 1 for the first.
    const FACTORS: [f64; 8] = [
        1.0,
        1.387_039_845,
        1.306_562_965,
        1.175_875_602,
        1.0,
        0.785_694_958,
        0.541_196_100,
        0.275_899_379,
    ];
    let mut scale = FACTORS;
    let mut k = 0;
    while k < 8 {
        // 4 for each direction: 8 for the transform, 2 for the samples.
        scale[k] *= 4.0;
        k += 1;
    }
    scale
};

/// Blocks transformed at once: enough for the compiler to see the loops.
pub(super) const TILE: usize = 4;

/// Four blocks side by side.
pub(super) type Tile = [[i16; 8 * TILE]; 8];

/// Frequencies of blocks of samples, centred on zero and given at twice their
/// value. They come transposed: horizontal frequencies go down.
///
/// Sixteen bits are enough: no input can take a frequency above 25,900.
#[inline(always)]
pub(super) fn transform(tile: &mut Tile) -> [Block; TILE] {
    columns(tile);
    let mut blocks = by_columns(tile);
    for block in &mut blocks {
        columns(block);
    }
    blocks
}

/// `x · factor / 65536`.
#[inline(always)]
fn times(x: i16, factor: i16) -> i16 {
    ((i32::from(x) * i32::from(factor)) >> 16) as i16
}

/// Transform every column.
#[inline(always)]
fn columns<const N: usize>(rows: &mut [[i16; N]; 8]) {
    const fn factor(x: f64) -> i16 {
        (x * 65536.0) as i16
    }
    const F0_382: i16 = factor(0.382_683_433);
    const F0_541: i16 = factor(1.0 - 0.541_196_100);
    const F0_707: i16 = factor(1.0 - std::f64::consts::FRAC_1_SQRT_2);
    const F1_306: i16 = factor(0.306_562_965);
    // Indices, because rows are read and written together.
    #[allow(clippy::needless_range_loop)]
    for i in 0..N {
        let x: [i16; 8] = [
            rows[0][i], rows[1][i], rows[2][i], rows[3][i], rows[4][i], rows[5][i], rows[6][i],
            rows[7][i],
        ];
        let (s0, s1, s2, s3) = (x[0] + x[7], x[1] + x[6], x[2] + x[5], x[3] + x[4]);
        let (d0, d1, d2, d3) = (x[0] - x[7], x[1] - x[6], x[2] - x[5], x[3] - x[4]);

        let (t0, t1, t2, t3) = (s0 + s3, s1 + s2, s1 - s2, s0 - s3);
        let z1 = t2 + t3;
        let z1 = z1 - times(z1, F0_707);
        rows[0][i] = t0 + t1;
        rows[4][i] = t0 - t1;
        rows[2][i] = t3 + z1;
        rows[6][i] = t3 - z1;

        let (t0, t1, t2) = (d3 + d2, d2 + d1, d1 + d0);
        let z5 = times(t0 - t2, F0_382);
        let z2 = t0 - times(t0, F0_541) + z5;
        let z4 = t2 + times(t2, F1_306) + z5;
        let z3 = t1 - times(t1, F0_707);
        let (z11, z13) = (d0 + z3, d0 - z3);
        rows[5][i] = z13 + z2;
        rows[3][i] = z13 - z2;
        rows[1][i] = z11 + z4;
        rows[7][i] = z11 - z4;
    }
}

/// The columns of each block, as rows.
///
/// Interleaving the two halves of 2ⁿ values rotates the bits of their
/// indices, here three for the row, two for the block and three for the
/// column. After three times, the row comes last. Processors have an
/// instruction for that, and compilers find it.
#[inline(always)]
fn by_columns(tile: &Tile) -> [Block; TILE] {
    const VALUES: usize = 64 * TILE;
    let mut values = [0; VALUES];
    values.copy_from_slice(tile.as_flattened());
    for _ in 0..3 {
        let (first, second) = values.split_at(VALUES / 2);
        let mut mixed = [0; VALUES];
        for ((pair, &a), &b) in mixed.as_chunks_mut().0.iter_mut().zip(first).zip(second) {
            *pair = [a, b];
        }
        values = mixed;
    }
    let mut blocks = [[[0; 8]; 8]; TILE];
    blocks
        .as_flattened_mut()
        .as_flattened_mut()
        .copy_from_slice(&values);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequencies_are_those_of_the_cosine_transform() {
        let mut state = 1u32;
        let mut tile = [[0i16; 8 * TILE]; 8];
        for (i, sample) in tile.as_flattened_mut().iter_mut().enumerate() {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let noise = (state >> 16) as i16 & 255;
            // The second block holds the largest values there can be.
            let is_extreme = i / 8 % TILE == 1;
            let value = if is_extreme { noise / 128 * 255 } else { noise };
            *sample = 2 * value - 256;
        }
        let samples = tile;
        let blocks = transform(&mut tile);
        let cosine = |x: usize, k: usize| {
            let scale = if k == 0 { 0.125f64.sqrt() } else { 0.5 };
            scale * (((2 * x + 1) * k) as f64 * std::f64::consts::PI / 16.0).cos()
        };
        for (place, block) in blocks.iter().enumerate() {
            for (across, row) in block.iter().enumerate() {
                for (down, &found) in row.iter().enumerate() {
                    let mut exact = 0.0;
                    for (y, samples) in samples.iter().enumerate() {
                        for (x, &sample) in samples[8 * place..][..8].iter().enumerate() {
                            exact += f64::from(sample) / 2.0 * cosine(x, across) * cosine(y, down);
                        }
                    }
                    let found = f64::from(found) / (SCALE[across] * SCALE[down]);
                    assert!((found - exact).abs() < 3.0, "{found} is not {exact}");
                }
            }
        }
    }
}
