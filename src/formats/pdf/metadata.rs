//! PDF metadata extraction: page geometry, encryption, title.
//!
//! `metadata()`, `decode()` and the text renderers all read these properties
//! from here, so they cannot disagree about them.

use pdf_oxide::PdfDocument;
use pdf_oxide::object::Object;
use pdf_oxide::optional_content::decode_pdf_text_string;

use crate::error::{IdpError, IdpResult, Warning, WarningKind};
use crate::model::*;

use super::resources::resolve_object;

const US_LETTER: RawBox = RawBox {
    x: 0.0,
    y: 0.0,
    width: 612.0,
    height: 792.0,
};

/// Open a PDF whose content can be read: one that is not encrypted, or that
/// opens with the empty user password. The permission bits of such a document
/// are reported in its metadata, never enforced.
pub(crate) fn open(data: Vec<u8>) -> IdpResult<PdfDocument> {
    let doc = PdfDocument::from_bytes(data)
        .map_err(|e| IdpError::UnsupportedFormat(format!("Failed to open PDF: {}", e)))?;
    if doc.is_encrypted() && !doc.is_authenticated() {
        return Err(IdpError::EncryptedDocument);
    }
    Ok(doc)
}

/// A warning when the file does not end the way a PDF does: a partial download
/// opens all the same, with the missing objects left out.
pub(crate) fn truncation_warning(data: &[u8]) -> Option<Warning> {
    const END_MARKER: &[u8] = b"%%EOF";
    // Other bytes may follow the marker, zero padding in particular.
    let end = data.iter().rposition(|&byte| byte != 0)? + 1;
    let tail = &data[end.saturating_sub(1024)..end];
    let has_end = tail.windows(END_MARKER.len()).any(|w| w == END_MARKER);
    (!has_end).then(|| Warning {
        kind: WarningKind::TruncatedContent,
        message: "The file has no end marker (%%EOF); part of it may be missing".to_string(),
        page: None,
    })
}

pub(crate) fn page_count(doc: &PdfDocument) -> IdpResult<usize> {
    doc.page_count().map_err(|e| IdpError::Decode {
        context: "PDF page tree".into(),
        message: format!("Failed to get page count: {}", e),
    })
}

/// How one page is displayed: its visible box, `/Rotate` and `/UserUnit`.
///
/// Falls back to US Letter (612x792 pt) with a warning when the page has no
/// usable box.
pub(crate) fn extract_page_dims(
    doc: &PdfDocument,
    page_idx: usize,
    warnings: &mut Vec<Warning>,
) -> PageDimensions {
    let media_box = doc.get_page_media_box(page_idx).ok().and_then(raw_box);
    let Some(media_box) = media_box else {
        warnings.push(Warning {
            kind: WarningKind::MalformedContent,
            message: format!(
                "Page {}: failed to read page dimensions, falling back to US Letter (612x792 pt)",
                page_idx
            ),
            page: Some(page_idx as u32),
        });
        return PageDimensions::new(US_LETTER, None, 0);
    };
    let crop_box = doc.get_page_visible_box(page_idx).ok().and_then(raw_box);
    let rotation = doc.get_page_rotation(page_idx).unwrap_or(0);
    PageDimensions::new(media_box, crop_box, rotation as u16)
        .with_user_unit(user_unit(doc, page_idx).unwrap_or(1.0))
}

fn raw_box((x0, y0, x1, y1): (f32, f32, f32, f32)) -> Option<RawBox> {
    let size = ((x1 - x0).abs(), (y1 - y0).abs());
    let usable = size.0 > 0.0 && size.1 > 0.0 && size.0.is_finite() && size.1.is_finite();
    usable.then(|| RawBox::new(x0.min(x1), y0.min(y1), size.0, size.1))
}

/// `/UserUnit` belongs to the page itself; unlike the boxes and `/Rotate` it
/// is not inherited (ISO 32000-1 table 30).
fn user_unit(doc: &PdfDocument, page_idx: usize) -> Option<f32> {
    let page = doc.get_page(page_idx).ok()?;
    match resolve_object(doc, page.as_dict()?.get("UserUnit")?)? {
        Object::Integer(value) => Some(value as f32),
        Object::Real(value) => Some(value as f32),
        _ => None,
    }
}

/// Document-level metadata for a document returned by [`open`].
pub(crate) fn document_metadata(
    doc: &PdfDocument,
    data_len: usize,
    page_dimensions: Vec<PageDimensions>,
) -> DocumentMetadata {
    DocumentMetadata {
        format: DocumentFormat::Pdf,
        page_count: page_dimensions.len() as u32,
        page_count_provenance: PaginationProvenance::observed(PaginationBasis::PhysicalPages),
        page_dimensions,
        encrypted: doc.is_encrypted(),
        text_extraction_allowed: doc.permissions().is_none_or(|permissions| permissions.copy),
        file_size: data_len as u64,
        title: title(doc),
    }
}

/// `/Title` of the document information dictionary.
fn title(doc: &PdfDocument) -> Option<String> {
    let info = resolve_object(doc, doc.trailer().as_dict()?.get("Info")?)?;
    let title = resolve_object(doc, info.as_dict()?.get("Title")?)?;
    let title = decode_pdf_text_string(title.as_string()?);
    let title = title.trim_matches(|ch: char| ch.is_whitespace() || ch == '\0');
    (!title.is_empty()).then(|| title.to_string())
}

#[cfg(test)]
#[path = "metadata/tests.rs"]
mod tests;
