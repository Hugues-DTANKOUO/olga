//! PDF-coordinate line and rectangle extraction (stage 1 of the rules
//! pipeline).
//!
//! Reads stroked lines and stroked rectangle edges from a PDF page and
//! returns them as [`PdfSegment`]s in raw PDF coordinates (Y-up, points).
//! Classification into horizontal / vertical / oblique is deferred — this
//! stage is purely source-of-truth extraction.

use pdf_oxide::PdfDocument;

/// A line segment in raw PDF coordinates (Y axis pointing up, values in
/// PDF points).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PdfSegment {
    pub(crate) x0: f32,
    pub(crate) y0: f32,
    pub(crate) x1: f32,
    pub(crate) y1: f32,
}

/// The stroked straight lines and rectangle edges of a page.
///
/// Fill-only paths are skipped. A line is rebuilt from its bounding box, which
/// is exact for the axis-aligned lines a grid can show; oblique ones are
/// dropped by [`snap_to_grid`](super::snap_to_grid).
pub(crate) fn extract_pdf_segments(doc: &PdfDocument, page_idx: usize) -> Vec<PdfSegment> {
    let mut segments = Vec::new();
    for path in doc.extract_paths(page_idx).unwrap_or_default() {
        if !path.has_stroke() {
            continue;
        }
        let (left, bottom) = (path.bbox.x, path.bbox.y);
        let (right, top) = (left + path.bbox.width, bottom + path.bbox.height);
        let mut add = |x0, y0, x1, y1| segments.push(PdfSegment { x0, y0, x1, y1 });
        if path.is_straight_line() {
            add(left, bottom, right, top);
        } else if path.is_rectangle() {
            add(left, bottom, right, bottom);
            add(left, top, right, top);
            add(left, bottom, left, top);
            add(right, bottom, right, top);
        }
    }
    segments
}

/// Compute the axis-aligned bounding box of a set of segments in PDF
/// coordinates. Returns `None` when the slice is empty or contains only
/// non-finite endpoints.
pub(crate) fn pdf_segments_bounds(segments: &[PdfSegment]) -> Option<(f32, f32, f32, f32)> {
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    let mut any = false;
    for s in segments {
        for (x, y) in [(s.x0, s.y0), (s.x1, s.y1)] {
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            any = true;
        }
    }
    if !any {
        return None;
    }
    Some((min_x, min_y, max_x, max_y))
}
