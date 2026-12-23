use pdf_oxide::PdfDocument;
use pdf_oxide::elements::PathContent;
use pdf_oxide::object::Object;

use crate::error::{Warning, WarningKind};
use crate::model::{PageDimensions, Primitive};

use super::super::artifact_risk::ArtifactRiskCollector;
use super::super::pages::paths_to_primitives;
use super::super::paths::{convert_paths, filter_artifact_paths, scan_page_artifact_paths};
use super::super::tagged::TaggedPdfContext;
use super::super::types::RawPath;

pub(super) struct PagePathDecodeContext<'a> {
    pub doc: &'a PdfDocument,
    pub page_idx: usize,
    pub page_num: u32,
    pub page_dims: &'a PageDimensions,
    pub tagged_context: &'a TaggedPdfContext,
    pub resources: &'a Object,
    pub artifact_risk: &'a mut ArtifactRiskCollector,
    pub source_order: &'a mut u64,
    pub warnings: &'a mut Vec<Warning>,
    pub primitives: &'a mut Vec<Primitive>,
}

pub(super) fn extract_page_paths(ctx: PagePathDecodeContext<'_>) {
    let PagePathDecodeContext {
        doc,
        page_idx,
        page_num,
        page_dims,
        tagged_context,
        resources,
        artifact_risk,
        source_order,
        warnings,
        primitives,
    } = ctx;

    let artifact_paths = scan_page_artifact_paths(doc, page_num, resources, warnings);

    let paths = doc.extract_paths(page_idx).unwrap_or_else(|err| {
        warnings.push(Warning {
            kind: WarningKind::PartialExtraction,
            message: format!("Failed to extract vector paths on this page: {err}"),
            page: Some(page_num),
        });
        Vec::new()
    });
    let raw_paths_from_extract = filter_artifact_paths(
        convert_paths(&paths, page_num, warnings),
        artifact_paths.as_deref(),
        page_num,
        warnings,
    );

    let rects = paths
        .iter()
        .filter(|path| path.is_rectangle())
        .map(rect_path);
    let lines = paths
        .iter()
        .filter(|path| path.is_straight_line())
        .map(line_path);
    let extra_raw_paths = rects.chain(lines).collect();

    let merged = merge_raw_paths(raw_paths_from_extract, extra_raw_paths);

    let page_ctx = tagged_context.page_context(page_num);
    artifact_risk.note_paths(
        &merged,
        page_dims,
        page_num,
        tagged_context.use_structure_reading_order(),
        page_ctx,
    );
    paths_to_primitives(
        &merged,
        page_dims,
        page_num,
        source_order,
        warnings,
        primitives,
    );
}

fn rect_path(rect: &PathContent) -> RawPath {
    let b = &rect.bbox;
    let (stroke_r, stroke_g, stroke_b) = extract_stroke_color_from_path(rect);
    let (fill_r, fill_g, fill_b) = extract_fill_color_from_path(rect);
    RawPath::Rect {
        x: b.x,
        y: b.y,
        width: b.width,
        height: b.height,
        fill_r,
        fill_g,
        fill_b,
        stroke_r,
        stroke_g,
        stroke_b,
        stroke_thickness: rect.stroke_width,
    }
}

fn line_path(line: &PathContent) -> RawPath {
    let b = &line.bbox;
    let (r, g, blue) = extract_stroke_color_from_path(line);
    RawPath::Line {
        x0: b.x,
        y0: b.y,
        x1: b.x + b.width,
        y1: b.y + b.height,
        thickness: line.stroke_width,
        color_r: r.unwrap_or(0),
        color_g: g.unwrap_or(0),
        color_b: blue.unwrap_or(0),
    }
}

fn extract_stroke_color_from_path(path: &PathContent) -> (Option<u8>, Option<u8>, Option<u8>) {
    if let Some(ref c) = path.stroke_color {
        (
            Some((c.r * 255.0) as u8),
            Some((c.g * 255.0) as u8),
            Some((c.b * 255.0) as u8),
        )
    } else {
        (None, None, None)
    }
}

fn extract_fill_color_from_path(path: &PathContent) -> (Option<u8>, Option<u8>, Option<u8>) {
    if let Some(ref c) = path.fill_color {
        (
            Some((c.r * 255.0) as u8),
            Some((c.g * 255.0) as u8),
            Some((c.b * 255.0) as u8),
        )
    } else {
        (None, None, None)
    }
}

fn merge_raw_paths(primary: Vec<RawPath>, extra: Vec<RawPath>) -> Vec<RawPath> {
    if extra.is_empty() {
        return primary;
    }
    if primary.is_empty() {
        return extra;
    }

    fn path_bbox(p: &RawPath) -> (f32, f32, f32, f32) {
        match p {
            RawPath::Line { x0, y0, x1, y1, .. } => {
                (x0.min(*x1), y0.min(*y1), x0.max(*x1), y0.max(*y1))
            }
            RawPath::Rect {
                x,
                y,
                width,
                height,
                ..
            } => (*x, *y, x + width, y + height),
        }
    }

    let mut primary_bboxes: Vec<(f32, f32, f32, f32)> = primary.iter().map(path_bbox).collect();
    primary_bboxes.sort_by(|a, b| a.1.total_cmp(&b.1));

    let mut merged = primary;

    for extra_path in extra {
        let eb = path_bbox(&extra_path);
        let extra_area = ((eb.2 - eb.0) * (eb.3 - eb.1)).max(0.001);

        let overlaps = primary_bboxes.iter().any(|pb| {
            if pb.1 > eb.3 {
                return false;
            }
            if pb.3 < eb.1 {
                return false;
            }
            let overlap_x = (pb.2.min(eb.2) - pb.0.max(eb.0)).max(0.0);
            let overlap_y = (pb.3.min(eb.3) - pb.1.max(eb.1)).max(0.0);
            let overlap_area = overlap_x * overlap_y;
            overlap_area / extra_area > 0.5
        });

        if !overlaps {
            merged.push(extra_path);
        }
    }

    merged
}
