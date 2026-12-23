use crate::formats::xlsx::types::MergedRange;

/// Sheet limits (ECMA-376-1 §18.3.1.73): rows 1–1048576, columns A–XFD.
///
/// References beyond them are malformed. Honouring one would let a few bytes
/// of XML declare a grid of four billion rows.
pub(in super::super) const MAX_ROWS: u32 = 1_048_576;
const MAX_COLS: u32 = 16_384;

/// Parse an A1 reference (`B7`, `$B$7`) into zero-based `(row, col)`.
pub(in super::super) fn parse_cell_ref(cell: &str) -> Option<(u32, u32)> {
    let cell = cell.trim();
    let cell = cell.strip_prefix('$').unwrap_or(cell);
    let letters = cell.bytes().take_while(u8::is_ascii_alphabetic).count();
    if !(1..=3).contains(&letters) {
        return None;
    }
    let (letters, row) = cell.split_at(letters);
    let row = row.strip_prefix('$').unwrap_or(row);

    let col = letters.bytes().fold(0, |col, letter| {
        col * 26 + u32::from(letter.to_ascii_uppercase() - b'A') + 1
    });
    let row: u32 = row.parse().ok()?;
    ((1..=MAX_ROWS).contains(&row) && col <= MAX_COLS).then(|| (row - 1, col - 1))
}

pub(in super::super) fn parse_cell_range(range: &str) -> Option<MergedRange> {
    let (start_row, start_col, end_row, end_col) = parse_cell_rect_ref(range)?;
    Some(MergedRange {
        start_row,
        start_col,
        rowspan: end_row - start_row + 1,
        colspan: end_col - start_col + 1,
    })
}

/// Parse `A1` or `A1:B2` into `(start_row, start_col, end_row, end_col)`.
///
/// Any two opposite corners describe the same rectangle, so `B2:A1` is valid
/// and comes back normalised.
pub(in super::super) fn parse_cell_rect_ref(range: &str) -> Option<(u32, u32, u32, u32)> {
    let (first, second) = range.split_once(':').unwrap_or((range, range));
    let (row_a, col_a) = parse_cell_ref(first)?;
    let (row_b, col_b) = parse_cell_ref(second)?;
    Some((
        row_a.min(row_b),
        col_a.min(col_b),
        row_a.max(row_b),
        col_a.max(col_b),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_references() {
        assert_eq!(parse_cell_ref("A1"), Some((0, 0)));
        assert_eq!(parse_cell_ref("$C$12"), Some((11, 2)));
        assert_eq!(parse_cell_ref("XFD1048576"), Some((1_048_575, 16_383)));
        for malformed in [
            "",
            "A",
            "7",
            "A0",
            "1A",
            "A1B",
            "A-1",
            "É1",
            "XFE1",
            "A1048577",
            "ZZZZZZZZZZ1",
            "A99999999999",
        ] {
            assert_eq!(parse_cell_ref(malformed), None, "{malformed}");
        }
    }

    #[test]
    fn inverted_ranges_are_normalised() {
        assert_eq!(parse_cell_rect_ref("C5:A2"), Some((1, 0, 4, 2)));
        assert_eq!(parse_cell_rect_ref("A5:C2"), Some((1, 0, 4, 2)));
        assert_eq!(parse_cell_rect_ref("A1:B2:C3"), None);
    }
}
