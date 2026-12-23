//! PDF format decoder.
//!
//! Extracts text (with per-character positions), vector paths (lines, rectangles),
//! and images from text-extractable PDFs using `pdf_oxide`.
//!
//! Key design notes:
//! - PDF coordinates have Y=0 at BOTTOM; we flip to Y=0 at TOP via PageDimensions.
//! - Characters are grouped into text spans based on font properties + proximity.
//! - Tagged PDFs contribute format-derived reading order and semantic hints when
//!   the structure tree is present and not marked suspect.
//! - Tagged-PDF text emission now qualifies mixed pages explicitly: spans that
//!   fall back to physical order and structure items that do not bind to text
//!   both surface as warnings instead of staying implicit.
//! - The tagged path now also builds an internal semantic graph, retains
//!   section-like boundaries as primitive hints when they can be anchored to
//!   text, and captures `ObjectRef` placeholders instead of silently discarding
//!   them.
//! - Vector paths are critical for downstream table detection.
//! - This decoder emits raw positioned Primitives — the structure engine adds
//!   structure later.
//! - Out of scope: scanned (image-only) PDFs, cross-page structure recovery,
//!   and full multi-column reading order reconstruction for untagged PDFs.

pub(crate) mod annotations;
mod artifact_image;
mod artifact_risk;
mod artifact_text;
pub(crate) mod bidi;
mod decode;
mod forms;
pub(crate) mod glyphs;
pub(crate) mod guard;
mod language;
mod marked_content;
pub(crate) mod metadata;
pub(crate) mod pages;
mod paths;
pub(crate) mod resources;
pub(crate) mod tagged;
pub(crate) mod types;

use crate::error::IdpResult;
use crate::model::DocumentMetadata;
use crate::traits::{DecodeResult, FormatDecoder};

use decode::decode_pdf;
use guard::guarded;

const PDF_EXTENSIONS: &[&str] = &["pdf"];

// ---------------------------------------------------------------------------
// PdfDecoder — public entry point
// ---------------------------------------------------------------------------

/// PDF format decoder using pdf_oxide.
pub struct PdfDecoder;

impl FormatDecoder for PdfDecoder {
    fn name(&self) -> &str {
        "PDF"
    }

    fn supported_extensions(&self) -> &[&str] {
        PDF_EXTENSIONS
    }

    fn metadata(&self, data: &[u8]) -> IdpResult<DocumentMetadata> {
        guarded(|| {
            let doc = metadata::open(data.to_vec())?;
            // The decoder reports the same warnings, attached to its result.
            let mut warnings = Vec::new();
            let page_dimensions = (0..metadata::page_count(&doc)?)
                .map(|page_idx| metadata::extract_page_dims(&doc, page_idx, &mut warnings))
                .collect();
            Ok(metadata::document_metadata(
                &doc,
                data.len(),
                page_dimensions,
            ))
        })
    }

    fn decode(&self, data: Vec<u8>) -> IdpResult<DecodeResult> {
        guarded(|| decode_pdf(data))
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
