//! Output renderers.
//!
//! Three renderers are provided:
//!
//! - [`json`] — Structured JSON with bounding boxes, confidence, provenance.
//!   Designed for programmatic consumption by downstream pipelines that need a
//!   structured representation of the document.
//!
//! - [`spatial`] — Plain text with faithful spatial placement. Each word is
//!   placed at its exact geometric position from the PDF. No semantic markup.
//!
//! - [`markdown`] — Markdown with faithful spatial placement plus inline
//!   formatting (**bold**, *italic*, `[links](url)`). Same geometric approach
//!   as spatial, enriched with font and annotation metadata.

// PDF-specific spatial renderers + their helpers — gated on the `pdf`
// feature per v0.1.2 `[features]` block. These modules consume
// `pdf_oxide::layout::TextChar` + PDF segments directly and have no
// meaningful rendering path without PDF support.
//
// `json` + `md_tree` + `text_tree` + `prim_spatial` below remain
// feature-agnostic — they operate on `DocumentNode` / generic
// `Primitive` shapes that work for DOCX / XLSX / HTML.
#[cfg(feature = "pdf")]
pub(crate) mod col_resolve;
pub mod json;
#[cfg(feature = "pdf")]
pub mod markdown;
pub mod md_tree;
#[cfg(feature = "pdf")]
pub(crate) mod pdf_grid;
pub mod prim_spatial;
#[cfg(feature = "pdf")]
pub(crate) mod row_cluster;
#[cfg(feature = "pdf")]
pub(crate) mod rules;
#[cfg(feature = "pdf")]
pub mod spatial;
pub(crate) mod table_grid;
pub mod text_tree;
mod tree_layout;

/// Output format selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Json,
    Text,
    Markdown,
}

impl std::fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json => write!(f, "json"),
            Self::Text => write!(f, "text"),
            Self::Markdown => write!(f, "markdown"),
        }
    }
}

impl std::str::FromStr for OutputFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "text" | "txt" => Ok(Self::Text),
            "markdown" | "md" => Ok(Self::Markdown),
            other => Err(format!(
                "unknown format '{}' (expected: json, text, markdown/md)",
                other
            )),
        }
    }
}
