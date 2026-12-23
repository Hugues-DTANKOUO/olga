//! Text shown by annotations: filled form fields, free text and stamps.
//!
//! This text is not part of the page content. An annotation normally carries
//! an appearance stream, a Form XObject that viewers draw into its rectangle,
//! and drawing it the same way gives exact glyph positions. A field that was
//! filled without rebuilding its appearance only has a value, which is laid
//! out here in the field's rectangle.

use std::collections::HashMap;
use std::fmt::Write;

use pdf_oxide::PdfDocument;
use pdf_oxide::geometry::Rect;
use pdf_oxide::layout::TextChar;
use pdf_oxide::object::{Object, ObjectRef};
use pdf_oxide::optional_content::decode_pdf_text_string;

use super::super::resources::{PageObjects, resolve_object};
use super::extract::{number, rect, resolved};

type Dict = HashMap<String, Object>;

/// Invisible, Hidden and NoView (ISO 32000-1 table 165).
const HIDDEN_FLAGS: i64 = 0x01 | 0x02 | 0x20;
/// How far up `/Parent` a field value may be inherited from.
const MAX_FIELD_DEPTH: usize = 16;
const MAX_VALUE_FONT_SIZE: f32 = 12.0;

#[derive(Default)]
pub(crate) struct AnnotationText {
    /// Content stream that draws the appearances.
    pub(crate) content: Vec<u8>,
    /// The XObjects it refers to.
    pub(crate) xobjects: Vec<(String, ObjectRef)>,
    /// Values without an appearance, in page coordinates.
    pub(crate) values: Vec<TextChar>,
}

pub(crate) fn annotation_text(doc: &PdfDocument, page: &PageObjects) -> AnnotationText {
    let mut out = AnnotationText::default();
    let Some(annots) = resolved(doc, &page.dict, "Annots") else {
        return out;
    };
    for annot in annots.as_array().into_iter().flatten() {
        let Some(annot) = resolve_object(doc, annot) else {
            continue;
        };
        if let Some(annot) = annot.as_dict().filter(|annot| shows_text(doc, annot)) {
            out.add(doc, annot);
        }
    }
    out
}

fn shows_text(doc: &PdfDocument, annot: &Dict) -> bool {
    let flags = resolved(doc, annot, "F").and_then(|flags| flags.as_integer());
    flags.unwrap_or(0) & HIDDEN_FLAGS == 0
        && resolved(doc, annot, "Subtype").is_some_and(|subtype| {
            matches!(subtype.as_name(), Some("Widget" | "FreeText" | "Stamp"))
        })
}

impl AnnotationText {
    fn add(&mut self, doc: &PdfDocument, annot: &Dict) {
        let Some([ax, ay, bx, by]) = rect(doc, annot) else {
            return;
        };
        let target = Rect {
            x: ax.min(bx),
            y: ay.min(by),
            width: (ax - bx).abs(),
            height: (ay - by).abs(),
        };
        let drawn = appearance(doc, annot).and_then(|form| {
            let placement = placement(doc, form, &target)?;
            Some((form, placement))
        });
        if let Some((form, [sx, sy, tx, ty])) = drawn {
            let name = format!("OlgaAnnotation{}", self.xobjects.len());
            let mut operators = String::new();
            // Writing to a String cannot fail.
            let _ = writeln!(operators, "\nq {sx} 0 0 {sy} {tx} {ty} cm /{name} Do Q");
            self.content.extend_from_slice(operators.as_bytes());
            self.xobjects.push((name, form));
        } else if let Some(value) = value(doc, annot) {
            lay_out(&value, &target, &mut self.values);
        }
    }
}

/// The normal appearance: `/AP /N`, or its `/AS` state when it has several.
fn appearance(doc: &PdfDocument, annot: &Dict) -> Option<ObjectRef> {
    let appearances = resolved(doc, annot, "AP")?;
    let normal = appearances.as_dict()?.get("N")?;
    if let Some(reference) = normal.as_reference()
        && matches!(doc.load_object(reference), Ok(Object::Stream { .. }))
    {
        return Some(reference);
    }
    let state = resolved(doc, annot, "AS")?;
    let states = resolve_object(doc, normal)?;
    states.as_dict()?.get(state.as_name()?)?.as_reference()
}

/// Scale and offset that fit the form's transformed `/BBox` into the
/// annotation rectangle (ISO 32000-1 §12.5.5).
fn placement(doc: &PdfDocument, form: ObjectRef, target: &Rect) -> Option<[f32; 4]> {
    let form = doc.load_object(form).ok()?;
    let form = form.as_dict()?;
    let [x0, y0, x1, y1] = numbers(doc, form, "BBox")?;
    let [a, b, c, d, e, f] = numbers(doc, form, "Matrix").unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
        .map(|(x, y)| (a * x + c * y + e, b * x + d * y + f));
    let bounds = |axis: [f32; 4]| {
        let low = axis.into_iter().fold(f32::INFINITY, f32::min);
        let high = axis.into_iter().fold(f32::NEG_INFINITY, f32::max);
        (low, high - low)
    };
    let (left, width) = bounds(corners.map(|corner| corner.0));
    let (bottom, height) = bounds(corners.map(|corner| corner.1));
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    let (sx, sy) = (target.width / width, target.height / height);
    let placement = [sx, sy, target.x - left * sx, target.y - bottom * sy];
    placement
        .iter()
        .all(|value| value.is_finite())
        .then_some(placement)
}

fn numbers<const N: usize>(doc: &PdfDocument, dict: &Dict, key: &str) -> Option<[f32; N]> {
    let array = resolved(doc, dict, key)?;
    let array = array.as_array()?;
    let mut out = [0.0; N];
    for (slot, value) in out.iter_mut().zip(array.get(..N)?) {
        *slot = number(&resolve_object(doc, value)?)?;
    }
    Some(out)
}

/// The text of a field's `/V`, or of a free text's `/Contents`.
fn value(doc: &PdfDocument, annot: &Dict) -> Option<String> {
    let is_field = resolved(doc, annot, "Subtype")?.as_name() == Some("Widget");
    if !is_field {
        return text(doc, &resolved(doc, annot, "Contents")?);
    }
    // The value of a button is the name of its state, not text on the page.
    let kind = inherited(doc, annot, "FT")?;
    if !matches!(kind.as_name(), Some("Tx" | "Ch")) {
        return None;
    }
    text(doc, &inherited(doc, annot, "V")?)
}

fn text(doc: &PdfDocument, value: &Object) -> Option<String> {
    let text = match value {
        Object::String(bytes) => decode_pdf_text_string(bytes),
        Object::Array(choices) => {
            let choices: Vec<String> = choices
                .iter()
                .filter_map(|choice| {
                    let choice = resolve_object(doc, choice)?;
                    choice.as_string().map(decode_pdf_text_string)
                })
                .collect();
            choices.join("\n")
        }
        Object::Stream { .. } => decode_pdf_text_string(&value.decode_stream_data().ok()?),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

fn inherited(doc: &PdfDocument, field: &Dict, key: &str) -> Option<Object> {
    let mut field = field.clone();
    for _ in 0..MAX_FIELD_DEPTH {
        if let Some(value) = resolved(doc, &field, key) {
            return Some(value);
        }
        field = resolved(doc, &field, "Parent")?.as_dict()?.clone();
    }
    None
}

/// Spread each line of `value` over the rectangle, from the top.
fn lay_out(value: &str, target: &Rect, out: &mut Vec<TextChar>) {
    let lines: Vec<&str> = value.lines().collect();
    let size = (target.height / lines.len().max(1) as f32 * 0.8).min(MAX_VALUE_FONT_SIZE);
    if !(size.is_finite() && size > 0.0) {
        return;
    }
    let top = target.y + target.height;
    for (row, line) in lines.iter().enumerate() {
        let width = (target.width / line.chars().count().max(1) as f32).min(size * 0.5);
        let y = if lines.len() == 1 {
            target.y + (target.height - size) / 2.0
        } else {
            top - (row + 1) as f32 * size * 1.25
        };
        out.extend(line.chars().enumerate().map(|(column, char)| {
            let x = target.x + column as f32 * width;
            TextChar {
                char,
                bbox: Rect {
                    x,
                    y,
                    width,
                    height: size,
                },
                font_size: size,
                origin_x: x,
                origin_y: y,
                advance_width: width,
                rendered_advance: width,
                ..TextChar::default()
            }
        }));
    }
}
