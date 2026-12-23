//! Raw-char to [`TextSpan`] grouping pipeline (the `extract_chars` path).
//!
//! Given per-glyph [`RawChar`]s emitted by pdf_oxide, cluster them into
//! visual lines, merge runs with consistent font/format into spans, and
//! synthesize inter-word spaces from geometric gaps.

use crate::formats::pdf::bidi::reading_order;
use crate::formats::pdf::glyphs::QuarterTurn;
use crate::formats::pdf::types::*;
use crate::model::*;

use super::clustering::cluster_chars_into_lines;
use super::direction::infer_span_text_direction;

/// Group raw characters into text spans.
///
/// The characters are measured in the upright frame of `turn`; the spans come
/// out placed on the displayed page.
///
/// Algorithm (v2):
/// 1. Sort characters by position (top-to-bottom, left-to-right) so we don't
///    depend on PDF emission order, which is not guaranteed.
/// 2. For each character, check if it belongs to the current span:
///    - Same font properties (name, size, bold, italic)
///    - Horizontal proximity using advance_width (preferred) or bbox gap (fallback)
///    - Vertical alignment within LINE_DRIFT_RATIO of font_size
/// 3. Insert inter-word spaces when the gap exceeds WORD_GAP_RATIO
/// 4. Propagate dominant color into the span
///
/// References:
/// - PDFMiner LAParams: char_margin=2.0, word_margin=0.1, line_overlap=0.5
/// - PdfPig: 20% Manhattan distance threshold
/// - pdf_oxide advance_width: typographic metric from font Widths dictionary
pub(crate) fn group_chars_into_spans(
    chars: &[RawChar],
    page_dims: &PageDimensions,
    turn: QuarterTurn,
) -> Vec<TextSpan> {
    if chars.is_empty() {
        return Vec::new();
    }

    // Step 1: Sort by position to ensure correct processing order.
    // PDF content streams do NOT guarantee characters arrive in reading order.
    //
    // We cannot simply sort by (y, x): on skewed scans (e.g. slightly rotated
    // documents) chars on the same visual line have slightly different raw_y,
    // and a pure y-sort reverses reading order. Instead we cluster chars into
    // visual lines based on vertical overlap, order the lines by baseline, and
    // sort by x within each line.
    let sorted_chars: Vec<&RawChar> = cluster_chars_into_lines(chars);

    let mut spans: Vec<TextSpan> = Vec::new();
    let mut current_chars: Vec<&RawChar> = Vec::new();

    for ch in &sorted_chars {
        if ch.text.is_whitespace() && ch.raw_width <= 0.0 {
            // The next visible character reconstructs a spacing gap if needed.
            continue;
        }

        let should_break = if let Some(prev) = current_chars.last() {
            if prev.font_name != ch.font_name
                || (prev.font_size - ch.font_size).abs() > 0.5
                || prev.is_bold != ch.is_bold
                || prev.is_italic != ch.is_italic
                || prev.mcid != ch.mcid
            {
                true
            } else {
                let font_size = prev.font_size.max(1.0);
                let h_gap = gap_between(prev, ch);
                let v_drift = (ch.origin_y - prev.origin_y).abs();

                h_gap > font_size * SPAN_BREAK_GAP_RATIO
                    || v_drift > font_size * LINE_DRIFT_RATIO
                    || ch.raw_x < prev.raw_x - font_size * NEWLINE_BACKTRACK_RATIO
            }
        } else {
            false
        };

        if should_break && !current_chars.is_empty() {
            if let Some(span) = flush_span(&current_chars, page_dims, turn) {
                spans.push(span);
            }
            current_chars.clear();
        }

        current_chars.push(ch);
    }

    if !current_chars.is_empty()
        && let Some(span) = flush_span(&current_chars, page_dims, turn)
    {
        spans.push(span);
    }

    spans
}

fn flush_span(
    chars: &[&RawChar],
    page_dims: &PageDimensions,
    turn: QuarterTurn,
) -> Option<TextSpan> {
    if chars.is_empty() {
        return None;
    }
    let on_page = |rect| {
        let (x, y, width, height) = turn.undo_rect(rect);
        page_dims.normalize_bbox(x, y, width, height, true)
    };

    let mut visual: Vec<(char, BoundingBox)> = Vec::with_capacity(chars.len());
    for (i, ch) in chars.iter().enumerate() {
        if i > 0 {
            let prev = chars[i - 1];
            // Synthesize an inter-word space only when neither side is
            // already whitespace. Justified PDFs combine a real space glyph
            // with a large TJ displacement for inter-word stretching, which
            // would otherwise double-count: once as the real space, once as
            // a geometry-driven synthetic space. Suppressing the synthetic
            // on either adjacency keeps single spaces single and lets the
            // real whitespace represent the break.
            let already_spaced = prev.text.is_whitespace() || ch.text.is_whitespace();
            let gap = gap_between(prev, ch);
            if gap > prev.font_size.max(1.0) * WORD_GAP_RATIO && !already_spaced {
                let left = prev.raw_x + prev.raw_width;
                visual.push((' ', on_page((left, prev.raw_y, gap, prev.raw_height))));
            }
        }
        let bbox = on_page((ch.raw_x, ch.raw_y, ch.raw_width, ch.raw_height));
        visual.push((ch.text, bbox));
    }

    let visual_text: Vec<char> = visual.iter().map(|(ch, _)| *ch).collect();
    let mut char_bboxes = match reading_order(&visual_text) {
        Some(order) => order.into_iter().map(|at| visual[at]).collect(),
        None => visual,
    };
    let text: String = char_bboxes.iter().map(|(ch, _)| *ch).collect();
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return None;
    }

    let leading_spaces = text.chars().take_while(|ch| ch.is_whitespace()).count();
    let trailing_spaces = text
        .chars()
        .rev()
        .take_while(|ch| ch.is_whitespace())
        .count();
    if leading_spaces > 0 || trailing_spaces > 0 {
        let end = char_bboxes.len() - trailing_spaces;
        char_bboxes = char_bboxes[leading_spaces..end].to_vec();
    }

    let min_x = chars.iter().map(|c| c.raw_x).fold(f32::INFINITY, f32::min);
    let max_x = chars
        .iter()
        .map(|c| c.raw_x + c.raw_width)
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = chars.iter().map(|c| c.raw_y).fold(f32::INFINITY, f32::min);
    let max_y = chars
        .iter()
        .map(|c| c.raw_y + c.raw_height)
        .fold(f32::NEG_INFINITY, f32::max);

    let merged_bbox = on_page((min_x, min_y, max_x - min_x, max_y - min_y));

    let first = chars.first()?;
    let color = compute_span_color(chars);
    let (text_direction, text_direction_origin) = if turn.is_sideways_on(page_dims) {
        (TextDirection::TopToBottom, ValueOrigin::Observed)
    } else {
        infer_span_text_direction(chars)
    };

    Some(TextSpan {
        content: trimmed,
        bbox: merged_bbox,
        font_name: first.font_name.clone(),
        font_size: first.font_size,
        is_bold: first.is_bold,
        is_italic: first.is_italic,
        color,
        text_direction,
        text_direction_origin,
        mcid: first.mcid,
        char_bboxes,
    })
}

/// Empty distance between two neighbouring glyphs of a line.
fn gap_between(prev: &RawChar, ch: &RawChar) -> f32 {
    if prev.advance_width > 0.0 {
        ch.origin_x - (prev.origin_x + prev.advance_width)
    } else {
        ch.raw_x - (prev.raw_x + prev.raw_width)
    }
}

fn compute_span_color(chars: &[&RawChar]) -> Option<Color> {
    if chars.is_empty() {
        return None;
    }

    let first = chars[0];
    let r = (first.color_r * 255.0) as u8;
    let g = (first.color_g * 255.0) as u8;
    let b = (first.color_b * 255.0) as u8;

    if r == 0 && g == 0 && b == 0 {
        None
    } else {
        Some(Color::rgb(r, g, b))
    }
}
