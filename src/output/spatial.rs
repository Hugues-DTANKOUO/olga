//! Plain-text renderer for PDF pages.
//!
//! Every word keeps the place it has on the page. The targets of links are
//! listed at the end of the line that holds them.

use super::pdf_grid::{GridConfig, PdfPage, Row, render_pdf};
use crate::error::IdpResult;

/// Configuration of the text renderer.
pub type SpatialConfig = GridConfig;
/// One rendered page.
pub type SpatialPage = PdfPage;

/// Render every page of a PDF, blank ones included.
///
/// Fails when the document cannot be opened. A page that cannot be read
/// reports it in [`PdfPage::error`](SpatialPage::error).
pub fn render_from_bytes(pdf: &[u8], config: &SpatialConfig) -> IdpResult<Vec<SpatialPage>> {
    render_pdf(pdf, config, "text", write_row)
}

fn write_row(row: &Row) -> String {
    let mut line: String = row.cells.iter().collect();
    let mut urls: Vec<&str> = Vec::new();
    for url in row.runs.iter().filter_map(|run| run.link.as_deref()) {
        if !urls.contains(&url) {
            urls.push(url);
            line.push_str("  <");
            line.push_str(url);
            line.push('>');
        }
    }
    line
}
