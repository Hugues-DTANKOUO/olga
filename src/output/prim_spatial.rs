//! Sequential renderer for non-PDF formats (DOCX, XLSX).
//!
//! Takes raw [`Primitive`]s from the decoder (with semantic hints) and renders
//! them as clean text or Markdown.  Unlike the PDF spatial renderer which
//! positions characters on a coordinate grid, this renderer works
//! **sequentially**: it iterates primitives in source order and uses semantic
//! hints (headings, bold, tables, lists) to produce structured output.
//!
//! This is the right approach for DOCX/XLSX because their bounding boxes are
//! synthetic (flow-based or grid-indexed), not physical page coordinates.
//!
//! ## Algorithm
//!
//! 1. Group primitives by page (source order preserved)
//! 2. Walk each page's primitives sequentially
//! 3. Detect table regions (contiguous runs of `TableCell` / `TableHeader` hints)
//! 4. Emit non-table text with semantic formatting
//! 5. Emit collected table regions as GFM (markdown) or aligned ASCII (text)

#[path = "prim_spatial/blocks.rs"]
mod blocks;
#[path = "prim_spatial/render.rs"]
mod render;
#[path = "prim_spatial/tables.rs"]
mod tables;
#[cfg(test)]
#[path = "prim_spatial/tests.rs"]
mod tests;

use std::collections::BTreeMap;

use crate::model::Primitive;

use self::blocks::extract_blocks;
use self::render::{ensure_blank_line, render_blocks};

/// Render primitives as plain text (sequential, hint-aware).
pub fn render_text(primitives: &[Primitive]) -> String {
    join_pages(&render_pages(primitives, false), false)
}

/// Render primitives as Markdown (sequential, hint-enriched).
pub fn render_markdown(primitives: &[Primitive]) -> String {
    join_pages(&render_pages(primitives, true), true)
}

/// Render every page that holds text, keyed by its zero-based index.
///
/// The pages come from the primitives, never from `metadata.page_count`: that
/// count is copied from what the authoring application wrote, which can miss
/// pages or claim billions.
pub(crate) fn render_pages(primitives: &[Primitive], markdown: bool) -> BTreeMap<u32, String> {
    let mut pages: BTreeMap<u32, Vec<&Primitive>> = BTreeMap::new();
    for primitive in primitives {
        pages.entry(primitive.page).or_default().push(primitive);
    }
    pages
        .into_iter()
        .filter_map(|(page, mut page_primitives)| {
            page_primitives.sort_by_key(|p| p.source_order);
            let mut out = String::new();
            render_blocks(&extract_blocks(&page_primitives), &mut out, markdown);
            out.truncate(out.trim_end().len());
            (!out.is_empty()).then_some((page, out))
        })
        .collect()
}

fn join_pages(pages: &BTreeMap<u32, String>, markdown: bool) -> String {
    let mut out = String::new();
    for (&page, content) in pages {
        if page > 0 {
            ensure_blank_line(&mut out);
            if markdown {
                out.push_str("---\n\n");
            } else {
                out.push_str(&format!("--- page {} ---\n\n", page + 1));
            }
        }
        out.push_str(content);
        out.push('\n');
    }
    out
}
