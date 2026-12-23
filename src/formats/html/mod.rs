//! HTML format decoder.
//!
//! Parses HTML documents via `scraper` (wrapping html5ever, WHATWG-compliant) by:
//! 1. Decoding the bytes as a browser would and parsing them into a DOM tree
//! 2. Walking the DOM in document order
//! 3. Mapping semantic elements to Primitives with SemanticHints
//! 4. Skipping non-content elements (script, style, nav, etc.)
//!
//! Design: HTML is always single-page (page=0). Geometry stays synthetic
//! `DomFlow`, but the walker now respects a small rendered subset from HTML
//! attributes and inline CSS: visibility, directionality, whitespace,
//! list-style ordering, and table captions. Full CSS layout fidelity remains
//! out of scope for this brick. When the decoder recovers structure from CSS
//! `display:*` or generic container fallbacks instead of native semantic HTML
//! or ARIA, it emits explicit heuristic warnings.

mod encoding;
mod render;
mod structure;
mod text;
mod types;
mod walker;

use crate::error::IdpResult;
use crate::model::*;
use crate::traits::{DecodeResult, FormatDecoder};

use encoding::decode_html_bytes;
use walker::walk_dom;

const HTML_EXTENSIONS: &[&str] = &["html", "htm", "xhtml"];

/// Explicit operating mode for the HTML decoder.
///
/// The current foundation brick is not a browser engine. It implements a
/// constrained static-rendered subset while keeping geometry in synthetic
/// DOM-flow space so downstream code can distinguish semantic recovery from
/// physical layout fidelity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlDecoderMode {
    /// Parse static HTML plus a constrained rendered subset (`display`,
    /// `visibility`, `direction`, `writing-mode`, `white-space`, list/table
    /// semantics), while emitting synthetic `DomFlow` geometry.
    StaticRenderedSubsetDomFlow,
}

// ---------------------------------------------------------------------------
// HtmlDecoder — the public entry point
// ---------------------------------------------------------------------------

/// HTML format decoder.
pub struct HtmlDecoder;

impl HtmlDecoder {
    pub fn new() -> Self {
        Self
    }

    pub const fn mode(&self) -> HtmlDecoderMode {
        HtmlDecoderMode::StaticRenderedSubsetDomFlow
    }
}

impl Default for HtmlDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatDecoder for HtmlDecoder {
    fn name(&self) -> &str {
        "HTML"
    }

    fn supported_extensions(&self) -> &[&str] {
        HTML_EXTENSIONS
    }

    fn metadata(&self, data: &[u8]) -> IdpResult<DocumentMetadata> {
        let html = decode_html_bytes(data, &mut Vec::new());
        let document = scraper::Html::parse_document(&html);
        Ok(document_metadata(&document, data.len()))
    }

    fn decode(&self, data: Vec<u8>) -> IdpResult<DecodeResult> {
        let mut primitives = Vec::new();
        let mut warnings = Vec::new();

        let html = decode_html_bytes(&data, &mut warnings);
        let document = scraper::Html::parse_document(&html);
        walk_dom(&document, &mut primitives, &mut warnings);

        let images = mirror_images_from_primitives(&primitives);

        Ok(DecodeResult {
            metadata: document_metadata(&document, data.len()),
            primitives,
            warnings,
            images,
        })
    }
}

fn document_metadata(document: &scraper::Html, file_size: usize) -> DocumentMetadata {
    let title = scraper::Selector::parse("title")
        .ok()
        .and_then(|selector| document.select(&selector).next())
        .map(|title| title.text().collect::<String>().trim().to_string())
        .filter(|title| !title.is_empty());

    DocumentMetadata {
        format: DocumentFormat::Html,
        page_count: 1,
        page_count_provenance: PaginationProvenance::synthetic(PaginationBasis::SingleLogicalPage),
        page_dimensions: vec![],
        encrypted: false,
        text_extraction_allowed: true,
        file_size: file_size as u64,
        title,
    }
}

/// Mirror each `PrimitiveKind::Image` into the dedicated images channel.
///
/// HTML decoders emit image primitives via the walker; duplicating those
/// entries onto the images channel keeps the primitive stream (and every
/// downstream renderer) byte-identical to its pre-Brick-B baseline.
fn mirror_images_from_primitives(
    primitives: &[crate::model::Primitive],
) -> Vec<crate::model::ExtractedImage> {
    use crate::model::{ExtractedImage, PrimitiveKind};

    primitives
        .iter()
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Image {
                format,
                data,
                alt_text,
            } => Some(ExtractedImage {
                page: p.page,
                bbox: p.bbox,
                format: *format,
                data: data.clone(),
                alt_text: alt_text.clone(),
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
