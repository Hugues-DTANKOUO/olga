//! Put superscripts and subscripts back on the line they belong to.
//!
//! A raised "2" sits on its own baseline, so anything that reads line by line
//! sees it before, after or between the words it qualifies, and "10²" comes
//! out as "102" or "2 10". Here a short run of clearly smaller glyphs, set
//! against a neighbour with nothing of the base line above or below it, is
//! moved to the neighbour's baseline and font. Digits and signs become their
//! Unicode super- or subscript form.
//!
//! pdf_oxide ignores the text rise operator, so a script raised that way
//! arrives on the baseline of its line. It takes the font of its neighbour
//! too, or it would be read as a block of its own.

use pdf_oxide::layout::TextChar;

/// Glyphs whose baselines differ by less than this share of their height sit
/// on the same line.
const SAME_BASELINE: f32 = 0.1;
const MAX_HEIGHT_RATIO: f32 = 0.85;
const MAX_RAISE: f32 = 0.65;
const MAX_DROP: f32 = 0.4;
const MAX_GAP: f32 = 0.25;
const MAX_OVERLAP: f32 = 0.15;
const MAX_RUN: usize = 12;

/// Expects upright glyphs sorted from the top of the page down. Only the
/// character, font and baseline of a moved glyph change; its box stays where
/// it was drawn.
pub(super) fn rejoin(glyphs: &mut [TextChar]) {
    let rows = baseline_rows(glyphs);
    let mut moves = Vec::new();
    for (index, small) in rows.iter().enumerate() {
        if small.min_h < small.max_h * MAX_HEIGHT_RATIO {
            let (small, base) = small.split_by_size(glyphs);
            for run in runs(glyphs, &small) {
                if let Some(anchor) = anchor(glyphs, &run, &base) {
                    moves.push((run, anchor));
                }
            }
        }
        let nearby = |other: &&Row| {
            let shift = small.y - other.y;
            shift <= other.max_h * MAX_RAISE
                && -shift <= other.max_h * MAX_DROP
                && small.min_h < other.max_h * MAX_HEIGHT_RATIO
        };
        let above = rows[..index].iter().rev().take(2);
        let below = rows[index + 1..].iter().take(2);
        let bases: Vec<&Row> = above.chain(below).filter(nearby).collect();
        if bases.is_empty() {
            continue;
        }
        for run in runs(glyphs, small) {
            if let Some(anchor) = bases.iter().find_map(|base| anchor(glyphs, &run, base)) {
                moves.push((run, anchor));
            }
        }
    }
    for (run, anchor) in moves {
        attach(glyphs, &run, anchor);
    }
}

struct Row {
    /// Visible glyphs, from left to right.
    glyphs: Vec<usize>,
    y: f32,
    min_h: f32,
    max_h: f32,
}

impl Row {
    /// The clearly smaller glyphs of a row, and the others.
    fn split_by_size(&self, glyphs: &[TextChar]) -> (Row, Row) {
        let limit = self.max_h * MAX_HEIGHT_RATIO;
        let (small, base): (Vec<usize>, Vec<usize>) = self
            .glyphs
            .iter()
            .partition(|&&index| glyphs[index].bbox.height < limit);
        let row = |glyphs| Row { glyphs, ..*self };
        (row(small), row(base))
    }
}

fn baseline_rows(glyphs: &[TextChar]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for (index, glyph) in glyphs.iter().enumerate() {
        if glyph.char.is_whitespace() {
            continue;
        }
        let (y, h) = (glyph.bbox.y, glyph.bbox.height);
        match rows.last_mut() {
            Some(row) if row.y - y <= h.min(row.min_h) * SAME_BASELINE => {
                row.glyphs.push(index);
                row.min_h = row.min_h.min(h);
                row.max_h = row.max_h.max(h);
            }
            _ => rows.push(Row {
                glyphs: vec![index],
                y,
                min_h: h,
                max_h: h,
            }),
        }
    }
    for row in &mut rows {
        row.glyphs
            .sort_by(|&a, &b| glyphs[a].bbox.x.total_cmp(&glyphs[b].bbox.x));
    }
    rows
}

/// Split a row where glyphs stop touching each other.
fn runs(glyphs: &[TextChar], row: &Row) -> Vec<Vec<usize>> {
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for &index in &row.glyphs {
        let glyph = &glyphs[index];
        let touches_last = runs.last().and_then(|run| run.last()).is_some_and(|&last| {
            let last = &glyphs[last];
            glyph.bbox.x - right(last) <= last.bbox.height * MAX_GAP
        });
        match runs.last_mut() {
            Some(run) if touches_last => run.push(index),
            _ => runs.push(vec![index]),
        }
    }
    runs
}

/// The glyph of `base` that `run` is set against, if it is a script of it.
fn anchor(glyphs: &[TextChar], run: &[usize], base: &Row) -> Option<usize> {
    if run.len() > MAX_RUN {
        return None;
    }
    let (x0, x1) = (glyphs[*run.first()?].bbox.x, right(&glyphs[*run.last()?]));
    let next = base
        .glyphs
        .partition_point(|&index| center(&glyphs[index]) < x0);
    if let Some(&index) = base.glyphs.get(next)
        && center(&glyphs[index]) <= x1
    {
        return None;
    }
    let fits = |index: &usize, gap: f32| {
        let h = glyphs[*index].bbox.height;
        gap <= h * MAX_GAP
            && gap >= -h * MAX_OVERLAP
            && run
                .iter()
                .all(|&small| glyphs[small].bbox.height < h * MAX_HEIGHT_RATIO)
    };
    let left = next
        .checked_sub(1)
        .map(|previous| base.glyphs[previous])
        .filter(|index| fits(index, x0 - right(&glyphs[*index])));
    left.or_else(|| {
        let index = *base.glyphs.get(next)?;
        fits(&index, glyphs[index].bbox.x - x1).then_some(index)
    })
}

fn attach(glyphs: &mut [TextChar], run: &[usize], anchor: usize) {
    let base = glyphs[anchor].clone();
    let shift = glyphs[run[0]].bbox.y - base.bbox.y;
    let form = |ch| {
        if shift.abs() <= glyphs[run[0]].bbox.height * SAME_BASELINE {
            None
        } else if shift > 0.0 {
            superscript(ch)
        } else {
            subscript(ch)
        }
    };
    let converted: Option<Vec<char>> = run.iter().map(|&index| form(glyphs[index].char)).collect();
    for (position, &index) in run.iter().enumerate() {
        let glyph = &mut glyphs[index];
        if let Some(converted) = &converted {
            glyph.char = converted[position];
        }
        glyph.origin_y = base.origin_y;
        glyph.font_name.clone_from(&base.font_name);
        glyph.font_size = base.font_size;
        glyph.font_weight = base.font_weight;
        glyph.is_italic = base.is_italic;
    }
}

fn right(glyph: &TextChar) -> f32 {
    glyph.bbox.x + glyph.bbox.width
}

fn center(glyph: &TextChar) -> f32 {
    glyph.bbox.x + glyph.bbox.width / 2.0
}

fn superscript(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4'..='9' => shifted(ch, '4', '⁴')?,
        '+' => '⁺',
        '-' | '−' | '–' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        _ => return None,
    })
}

fn subscript(ch: char) -> Option<char> {
    Some(match ch {
        '0'..='9' => shifted(ch, '0', '₀')?,
        '+' => '₊',
        '-' | '−' | '–' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        _ => return None,
    })
}

fn shifted(ch: char, from: char, to: char) -> Option<char> {
    char::from_u32(to as u32 + (ch as u32 - from as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_oxide::geometry::Rect;

    fn text(chars: &str, x: f32, y: f32, size: f32) -> Vec<TextChar> {
        let width = size * 0.5;
        chars
            .chars()
            .enumerate()
            .map(|(i, char)| TextChar {
                char,
                bbox: Rect {
                    x: x + i as f32 * width,
                    y,
                    width,
                    height: size,
                },
                origin_y: y,
                font_size: size,
                ..TextChar::default()
            })
            .collect()
    }

    fn rejoined(parts: Vec<Vec<TextChar>>) -> Vec<TextChar> {
        let mut glyphs = parts.concat();
        glyphs.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y));
        rejoin(&mut glyphs);
        glyphs.sort_by(|a, b| {
            (b.origin_y.total_cmp(&a.origin_y)).then_with(|| a.bbox.x.total_cmp(&b.bbox.x))
        });
        glyphs
    }

    fn read(parts: Vec<Vec<TextChar>>) -> String {
        rejoined(parts).iter().map(|glyph| glyph.char).collect()
    }

    #[test]
    fn an_exponent_joins_its_number() {
        let glyphs = rejoined(vec![
            text("10", 100.0, 500.0, 12.0),
            text("-6", 112.0, 504.0, 7.0),
            text("m", 125.0, 500.0, 12.0),
        ]);
        let line: String = glyphs.iter().map(|glyph| glyph.char).collect();
        assert_eq!(line, "10⁻⁶m");
        assert!(glyphs.iter().all(|glyph| glyph.origin_y == 500.0));
        assert_eq!(glyphs[2].bbox.y, 504.0, "the box stays where it was drawn");
    }

    #[test]
    fn an_index_joins_its_symbol() {
        let line = read(vec![
            text("H", 100.0, 500.0, 12.0),
            text("2", 106.0, 498.0, 7.0),
            text("O", 109.5, 500.0, 12.0),
        ]);
        assert_eq!(line, "H₂O");
    }

    #[test]
    fn raised_letters_keep_their_form() {
        let line = read(vec![
            text("4", 100.0, 500.0, 12.0),
            text("th", 106.0, 504.0, 7.0),
        ]);
        assert_eq!(line, "4th");
    }

    #[test]
    fn small_print_under_a_title_is_left_alone() {
        let line = read(vec![
            text("Title", 100.0, 500.0, 24.0),
            text("Subtitle", 100.0, 491.0, 9.0),
        ]);
        assert_eq!(line, "TitleSubtitle");
        let apart = read(vec![
            text("Total", 100.0, 500.0, 12.0),
            text("12", 150.0, 503.0, 8.0),
        ]);
        assert_eq!(apart, "12Total");
    }
}
