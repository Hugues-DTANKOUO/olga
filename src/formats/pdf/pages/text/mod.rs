//! Text extraction for PDF pages: raw-char grouping, line clustering,
//! direction inference and document-language detection.
//!
//! Public surface (re-exported to the parent `pages` module):
//! - [`group_chars_into_spans`] — the primary `extract_chars` pipeline
//! - [`infer_document_language_tag`] — document-level language inference from page-zero chars
//!
//! Internal layout:
//! - [`clustering`] — skew-aware line clustering over raw chars
//! - [`direction`] — text-direction inference and direction-dependent geometry
//! - [`grouping`] — `group_chars_into_spans` + `flush_span`
//! - [`language`] — CJK + RTL script counting for `/Lang` tag inference

mod clustering;
mod direction;
mod grouping;
mod language;

pub(crate) use grouping::group_chars_into_spans;
pub(crate) use language::infer_document_language_tag;
