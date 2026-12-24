//! PDF annotation-based link extraction.
//!
//! LaTeX/hyperref and many other PDF producers create hyperlinks as page-level
//! annotations (`/Annot /Subtype /Link /A << /S /URI /URI (url) >>`) rather
//! than Tagged PDF structure tree links. This module extracts those annotations
//! and attaches `HintKind::Link` hints to text primitives whose bounding boxes
//! overlap the annotation rectangle.

mod appearance;
mod extract;
mod overlap;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use pdf_oxide::PdfDocument;
use pdf_oxide::object::Object;

use crate::error::{Warning, WarningKind};
use crate::model::{
    BoundingBox, HintKind, HintSource, PageDimensions, Primitive, PrimitiveKind, SemanticHint,
};

pub(crate) use appearance::annotation_text;
pub(crate) use extract::{UriLink, uri_links};
use overlap::overlap_score;

/// Extract link annotations from a single PDF page and attach them as
/// `HintKind::Link` hints to matching text primitives.
///
/// Annotations are matched to primitives by bounding-box overlap: a primitive
/// is considered covered if at least 50% of its width overlaps the annotation
/// rectangle horizontally AND their vertical extents overlap.
pub(crate) fn apply_link_annotations(
    doc: &PdfDocument,
    page_num: u32,
    page_dims: &PageDimensions,
    page_dict: &HashMap<String, Object>,
    primitives: &mut [Primitive],
    warnings: &mut Vec<Warning>,
) {
    let links = match uri_links(doc, page_dict) {
        Ok(links) => links,
        Err(err) => {
            warnings.push(Warning {
                kind: WarningKind::PartialExtraction,
                message: format!("Page {page_num}: failed to extract link annotations: {err}"),
                page: Some(page_num),
            });
            return;
        }
    };
    let annotations: Vec<(BoundingBox, String)> = links
        .into_iter()
        .map(|link| {
            let bbox = page_dims.normalize_bbox(
                link.x0,
                link.y0,
                link.x1 - link.x0,
                link.y1 - link.y0,
                true,
            );
            (bbox, link.url)
        })
        .collect();

    if annotations.is_empty() {
        return;
    }

    for prim in primitives.iter_mut() {
        if prim.page != page_num {
            continue;
        }
        if !matches!(prim.kind, PrimitiveKind::Text { .. }) {
            continue;
        }
        if prim
            .hints
            .iter()
            .any(|h| matches!(h.kind, HintKind::Link { .. }))
        {
            continue;
        }

        let best = annotations
            .iter()
            .filter_map(|(bbox, url)| overlap_score(&prim.bbox, bbox).map(|score| (url, score)))
            .max_by(|a, b| a.1.total_cmp(&b.1));

        if let Some((url, _score)) = best {
            prim.hints.push(SemanticHint {
                kind: HintKind::Link {
                    url: url.clone(),
                    text: None,
                },
                confidence: 0.95,
                source: HintSource::FormatDerived,
            });
        }
    }
}
