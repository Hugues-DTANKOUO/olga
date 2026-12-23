use std::collections::HashMap;

use pdf_oxide::PdfDocument;
use pdf_oxide::object::Object;

use super::super::resources::resolve_object;

/// A `/Link` annotation that opens a URI, in unrotated PDF user space.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UriLink {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub url: String,
}

/// Every URI link of a page. Any value may be an indirect reference, and the
/// two corners of `/Rect` may come in any order (ISO 32000-1 §7.9.5).
pub(crate) fn uri_links(
    doc: &PdfDocument,
    page_dict: &HashMap<String, Object>,
) -> Result<Vec<UriLink>, String> {
    let Some(annots) = page_dict.get("Annots") else {
        return Ok(Vec::new());
    };
    let annots =
        resolve_object(doc, annots).ok_or_else(|| "Failed to resolve /Annots".to_string())?;
    if matches!(annots, Object::Null) {
        return Ok(Vec::new());
    }
    let annots = annots
        .as_array()
        .ok_or_else(|| "/Annots is not an array".to_string())?;
    Ok(annots
        .iter()
        .filter_map(|annot| uri_link(doc, &resolve_object(doc, annot)?))
        .collect())
}

fn uri_link(doc: &PdfDocument, annot: &Object) -> Option<UriLink> {
    let annot = annot.as_dict()?;
    if resolved(doc, annot, "Subtype")?.as_name() != Some("Link") {
        return None;
    }
    let url = resolved(doc, annot, "A")
        .and_then(|action| resolved(doc, action.as_dict()?, "URI"))
        .or_else(|| resolved(doc, annot, "URI"))
        .and_then(|uri| uri_text(&uri))?;
    let [ax, ay, bx, by] = rect(doc, annot)?;
    Some(UriLink {
        x0: ax.min(bx),
        y0: ay.min(by),
        x1: ax.max(bx),
        y1: ay.max(by),
        url,
    })
}

pub(super) fn resolved(
    doc: &PdfDocument,
    dict: &HashMap<String, Object>,
    key: &str,
) -> Option<Object> {
    resolve_object(doc, dict.get(key)?)
}

pub(super) fn rect(doc: &PdfDocument, annot: &HashMap<String, Object>) -> Option<[f32; 4]> {
    let rect = resolved(doc, annot, "Rect")?;
    let rect = rect.as_array()?;
    let mut corners = [0.0; 4];
    for (slot, value) in corners.iter_mut().zip(rect.get(..4)?) {
        *slot = number(&resolve_object(doc, value)?)?;
    }
    Some(corners)
}

fn uri_text(uri: &Object) -> Option<String> {
    let text = match uri.as_string() {
        Some(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        None => uri.as_name()?.to_string(),
    };
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn number(value: &Object) -> Option<f32> {
    value
        .as_real()
        .map(|real| real as f32)
        .or_else(|| value.as_integer().map(|integer| integer as f32))
        .filter(|number| number.is_finite())
}
