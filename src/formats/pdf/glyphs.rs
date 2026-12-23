//! Page glyphs, grouped by the way they are turned and measured upright.
//!
//! pdf_oxide reports the size of a glyph along the page axes, which collapses
//! the width of text turned by a quarter: a 90° run comes back as a pile of
//! zero-width characters. Such a run is therefore read a second time with the
//! page turned under it, which gives exact upright boxes and advances. The
//! [`QuarterTurn`] of each group maps those boxes back to the page.

use pdf_oxide::PdfDocument;
use pdf_oxide::extractors::TextExtractor;
use pdf_oxide::layout::TextChar;
use pdf_oxide::object::{Object, ObjectRef};

use crate::model::PageDimensions;

use super::annotations::annotation_text;
use super::resources::{PageObjects, resolve_object};

mod scripts;

/// How far a glyph may lean and still be read along an axis. Anything between
/// two axes (a diagonal watermark) stays in the frame it was drawn in.
const LEAN_TOLERANCE_DEG: f32 = 15.0;

/// Clockwise quarter turns that bring a run of text upright.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct QuarterTurn(u8);

impl QuarterTurn {
    pub(crate) const NONE: Self = Self(0);
    #[cfg(test)]
    pub(crate) const RIGHT: Self = Self(1);

    fn of_glyph(glyph: &TextChar) -> Self {
        let quarters = glyph.rotation_degrees / 90.0;
        let nearest = quarters.round();
        if (quarters - nearest).abs() * 90.0 > LEAN_TOLERANCE_DEG {
            return Self::NONE;
        }
        Self(nearest.rem_euclid(4.0) as u8 % 4)
    }

    /// Whether text of this turn runs up or down the displayed page.
    pub(crate) fn is_sideways_on(self, dims: &PageDimensions) -> bool {
        (self.0 + (dims.rotation / 90) as u8) % 2 == 1
    }

    /// Turn a point of the page into the upright frame.
    pub(crate) fn apply(self, x: f32, y: f32) -> (f32, f32) {
        match self.0 {
            1 => (y, -x),
            2 => (-x, -y),
            3 => (-y, x),
            _ => (x, y),
        }
    }

    fn inverse(self) -> Self {
        Self((4 - self.0) % 4)
    }

    /// Turn an `(x, y, width, height)` rectangle of the page upright.
    pub(crate) fn apply_rect(self, (x, y, w, h): Rect) -> Rect {
        let a = self.apply(x, y);
        let b = self.apply(x + w, y + h);
        (
            a.0.min(b.0),
            a.1.min(b.1),
            (a.0 - b.0).abs(),
            (a.1 - b.1).abs(),
        )
    }

    /// Map a rectangle of the upright frame back to the page.
    pub(crate) fn undo_rect(self, rect: Rect) -> Rect {
        self.inverse().apply_rect(rect)
    }

    /// Content-stream operator that turns everything drawn after it.
    fn operator(self) -> &'static [u8] {
        match self.0 {
            1 => b"0 -1 1 0 0 0 cm\n",
            2 => b"-1 0 0 -1 0 0 cm\n",
            3 => b"0 1 -1 0 0 0 cm\n",
            _ => b"",
        }
    }
}

/// `(x, y, width, height)`, y pointing up.
pub(crate) type Rect = (f32, f32, f32, f32);

/// Glyphs that share a [`QuarterTurn`], with boxes in the upright frame and
/// superscripts on the baseline of the text they qualify.
pub(crate) struct GlyphGroup {
    pub(crate) turn: QuarterTurn,
    pub(crate) glyphs: Vec<TextChar>,
}

/// The visible glyphs of a page.
pub(crate) struct PageGlyphs {
    /// Never holds an empty group.
    pub(crate) groups: Vec<GlyphGroup>,
    /// Glyphs left out because no part of them lies on the visible page.
    pub(crate) off_page: usize,
}

pub(crate) fn page_glyphs(
    doc: &PdfDocument,
    page_idx: usize,
    page: &PageObjects,
    dims: &PageDimensions,
) -> Result<PageGlyphs, String> {
    let mut content = doc
        .get_page_content_data(page_idx)
        .map_err(|err| err.to_string())?;
    let annotations = annotation_text(doc, page);
    let resources = with_xobjects(doc, &page.resources, annotations.xobjects);
    content.extend_from_slice(&annotations.content);

    let mut out = PageGlyphs {
        groups: Vec::new(),
        off_page: 0,
    };
    let read = |turn: QuarterTurn| -> Result<Vec<TextChar>, String> {
        let mut extractor = TextExtractor::new();
        extractor.set_page_index(page_idx as u32);
        extractor.set_resources(resources.clone());
        extractor.set_document(doc);
        // A broken font still leaves the text of the others readable.
        let _ = doc.load_fonts_public(&resources, &mut extractor);
        let turned;
        let stream: &[u8] = if turn == QuarterTurn::NONE {
            &content
        } else {
            turned = [turn.operator(), &content].concat();
            &turned
        };
        extractor
            .extract_owned(stream)
            .map_err(|err| err.to_string())
    };

    let mut upright = if PdfDocument::may_contain_text_public(&content) {
        read(QuarterTurn::NONE)?
    } else {
        Vec::new()
    };
    let mut turned = [false; 4];
    upright.retain(|glyph| {
        let turn = QuarterTurn::of_glyph(glyph);
        turned[turn.0 as usize] = true;
        turn == QuarterTurn::NONE
    });
    upright.extend(annotations.values);
    out.push(QuarterTurn::NONE, upright, dims);
    for quarter in 1..4 {
        if turned[quarter as usize] {
            let turn = QuarterTurn(quarter);
            let mut glyphs = read(turn)?;
            glyphs.retain(leans_little);
            out.push(turn, glyphs, dims);
        }
    }
    Ok(out)
}

fn leans_little(glyph: &TextChar) -> bool {
    let degrees = glyph.rotation_degrees.rem_euclid(360.0);
    degrees.min(360.0 - degrees) <= LEAN_TOLERANCE_DEG
}

fn with_xobjects(doc: &PdfDocument, resources: &Object, added: Vec<(String, ObjectRef)>) -> Object {
    let mut resources = resources.clone();
    if added.is_empty() {
        return resources;
    }
    let Object::Dictionary(entries) = &mut resources else {
        return resources;
    };
    let mut xobjects = entries
        .get("XObject")
        .and_then(|xobjects| resolve_object(doc, xobjects)?.as_dict().cloned())
        .unwrap_or_default();
    xobjects.extend(
        added
            .into_iter()
            .map(|(name, form)| (name, Object::Reference(form))),
    );
    entries.insert("XObject".to_string(), Object::Dictionary(xobjects));
    resources
}

impl PageGlyphs {
    fn push(&mut self, turn: QuarterTurn, mut glyphs: Vec<TextChar>, dims: &PageDimensions) {
        let found = glyphs.len();
        let visible = visible_box(dims, turn);
        glyphs.retain(|glyph| {
            let b = &glyph.bbox;
            touches((b.x, b.y, b.width, b.height), visible)
        });
        self.off_page += found - glyphs.len();
        if glyphs.is_empty() {
            return;
        }
        glyphs.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y));
        scripts::rejoin(&mut glyphs);
        self.groups.push(GlyphGroup { turn, glyphs });
    }
}

/// The visible page in the frame of `turn`.
pub(crate) fn visible_box(dims: &PageDimensions, turn: QuarterTurn) -> Rect {
    let page = &dims.crop_box;
    turn.apply_rect((page.x, page.y, page.width, page.height))
}

/// Whether two rectangles share a point. False when either has a coordinate
/// that is not a number.
pub(crate) fn touches(a: Rect, b: Rect) -> bool {
    a.0 <= b.0 + b.2 && a.0 + a.2 >= b.0 && a.1 <= b.1 + b.3 && a.1 + a.3 >= b.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_and_its_inverse_cancel_out() {
        let rect = (10.0, 20.0, 30.0, 40.0);
        for quarter in 0..4 {
            let turn = QuarterTurn(quarter);
            assert_eq!(turn.undo_rect(turn.apply_rect(rect)), rect);
        }
    }

    #[test]
    fn diagonal_glyphs_stay_in_the_frame_they_were_drawn_in() {
        let turn_of = |rotation_degrees| {
            QuarterTurn::of_glyph(&TextChar {
                rotation_degrees,
                ..TextChar::default()
            })
        };
        assert_eq!(turn_of(45.0), QuarterTurn(0));
        assert_eq!(turn_of(92.0), QuarterTurn(1));
        assert_eq!(turn_of(-90.0), QuarterTurn(3));
        assert_eq!(turn_of(-180.0), QuarterTurn(2));
        assert_eq!(turn_of(-3.0), QuarterTurn(0));
    }
}
