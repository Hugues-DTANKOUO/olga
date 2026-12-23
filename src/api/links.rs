//! `Link` — hyperlinks extracted from the document.
//!
//! Hyperlinks flow through the pipeline as `HintKind::Link` semantic
//! hints attached to text primitives. All three rich formats converge on this
//! representation:
//!
//! - **PDF**: page-level `/Annot /Link` annotations are projected onto the
//!   primitives they cover (see [`crate::formats::pdf::annotations`]).
//! - **DOCX**: `<w:hyperlink>` wrappers tag their inner text runs.
//! - **HTML**: `<a href>` elements tag their inner text nodes.
//!
//! The public API walks the decoded primitive stream, picks out every `Link`
//! hint, and collapses consecutive same-URL runs on the same page into a
//! single [`Link`] entry. A hint naming the words it is set on (a link amid a
//! paragraph) is an entry of its own.
//!
//! # Why consecutive-run coalescing?
//!
//! A single visual hyperlink is almost always split across several text
//! primitives (one per word, one per styled run). Producing one [`Link`]
//! per primitive would yield 3–5 near-duplicate entries per visual link —
//! noisy for search / indexing consumers. We merge primitives that satisfy
//! all three rules: same page, identical URL, and immediately adjacent
//! source-order. The result is one entry per visual link in the common
//! case, with a safe fallback: two unrelated links to the same URL that
//! happen to be interleaved with non-link content stay separate.

use serde::{Deserialize, Serialize};

use crate::model::{BoundingBox, HintKind, Primitive, PrimitiveKind};

/// A hyperlink discovered in the document.
///
/// `page` is **1-based** to match the rest of the public API. `bbox` is the
/// normalized bounding box spanning every primitive that contributed to the
/// link (see the module docs for the coalescing rules).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    /// Anchor text: the words the link is set on.
    pub text: String,
    /// Target URL, taken verbatim from the `HintKind::Link` hint.
    pub url: String,
    /// 1-based page number where the link appears.
    pub page: u32,
    /// Bounding box covering every coalesced primitive.
    pub bbox: BoundingBox,
}

/// Collect every link in the document, in source order.
///
/// Primitives are scanned in the order decoders emitted them. A link that
/// covers whole primitives is one entry however many it covers; links set on
/// parts of a primitive are one entry each.
pub(crate) fn collect_links(primitives: &[Primitive]) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    // Source order at which the last link would go on.
    let mut continues_at: Option<u64> = None;

    for prim in primitives {
        let mut expected = continues_at.take();
        let PrimitiveKind::Text { content, .. } = &prim.kind else {
            continue;
        };
        if content.is_empty() {
            continue;
        }
        let page = prim.page.saturating_add(1);

        for hint in &prim.hints {
            let HintKind::Link { url, text } = &hint.kind else {
                continue;
            };
            if url.is_empty() {
                continue;
            }
            if text.is_none() {
                continues_at = prim.source_order.checked_add(1);
                if expected.take() == Some(prim.source_order)
                    && let Some(last) = out.last_mut()
                    && last.page == page
                    && last.url == *url
                {
                    last.text.push_str(content);
                    last.bbox = last.bbox.merge(&prim.bbox);
                    continue;
                }
            } else {
                continues_at = None;
            }
            out.push(Link {
                text: text.as_ref().unwrap_or(content).clone(),
                url: url.clone(),
                page,
                bbox: prim.bbox,
            });
        }
    }

    out
}

/// Filter a document-level link list down to a single 1-based page.
pub(crate) fn filter_by_page(links: &[Link], page: u32) -> Vec<Link> {
    links.iter().filter(|l| l.page == page).cloned().collect()
}
