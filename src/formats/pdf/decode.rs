mod paths;
mod text;

use pdf_oxide::PdfDocument;
use pdf_oxide::object::Object;

use crate::error::{IdpResult, Warning, WarningKind};
use crate::model::*;
use crate::traits::DecodeResult;

use super::annotations::apply_link_annotations;
use super::artifact_image::{convert_images, scan_page_image_appearances};
use super::artifact_risk::ArtifactRiskCollector;
use super::artifact_text::build_text_artifact_suppression_plan;
use super::language::extract_declared_document_language;
use super::metadata;
use super::resources::load_page;
use super::tagged::load_tagged_pdf_context;
use super::types::RawImage;

pub(super) fn decode_pdf(data: Vec<u8>) -> IdpResult<DecodeResult> {
    let file_size = data.len();
    let truncation = metadata::truncation_warning(&data);
    let doc = metadata::open(data)?;
    let page_count = metadata::page_count(&doc)?;

    let mut primitives: Vec<Primitive> = Vec::with_capacity(page_count * 200);
    let mut warnings: Vec<Warning> = truncation.into_iter().collect();
    let mut images: Vec<ExtractedImage> = Vec::new();
    let mut source_order: u64 = 0;
    let page_dimensions: Vec<PageDimensions> = (0..page_count)
        .map(|page_idx| metadata::extract_page_dims(&doc, page_idx, &mut warnings))
        .collect();
    let declared_document_lang = extract_declared_document_language(&doc, &mut warnings);
    let tagged_context = load_tagged_pdf_context(&doc, &mut warnings);
    let artifact_plan = if tagged_context.use_structure_reading_order() {
        build_text_artifact_suppression_plan(&doc, &tagged_context, &page_dimensions, &mut warnings)
    } else {
        Default::default()
    };
    let mut extracted_document_chars = Vec::new();
    let mut artifact_risk = ArtifactRiskCollector::default();

    for (page_idx, page_dims) in page_dimensions.iter().enumerate() {
        let page_prim_start = primitives.len();
        let page_num = page_idx as u32;
        let page = match load_page(&doc, page_idx) {
            Ok(page) => page,
            Err(err) => {
                warnings.push(Warning {
                    kind: WarningKind::MalformedContent,
                    message: format!("Page {page_idx} could not be read: {err}"),
                    page: Some(page_num),
                });
                continue;
            }
        };

        text::extract_page_text(text::PageTextDecodeContext {
            doc: &doc,
            page_num,
            page: &page,
            page_dims,
            declared_document_lang: declared_document_lang.as_ref(),
            tagged_context: &tagged_context,
            artifact_rules: artifact_plan.rules_for_page(page_num),
            source_order: &mut source_order,
            warnings: &mut warnings,
            primitives: &mut primitives,
            extracted_document_chars: &mut extracted_document_chars,
        });

        paths::extract_page_paths(paths::PagePathDecodeContext {
            doc: &doc,
            page_idx,
            page_num,
            page_dims,
            tagged_context: &tagged_context,
            resources: &page.resources,
            artifact_risk: &mut artifact_risk,
            source_order: &mut source_order,
            warnings: &mut warnings,
            primitives: &mut primitives,
        });

        apply_link_annotations(
            &doc,
            page_num,
            page_dims,
            &page.dict,
            &mut primitives[page_prim_start..],
            &mut warnings,
        );

        extract_page_images(
            &doc,
            page_num,
            page_dims,
            &page.resources,
            &tagged_context,
            &mut warnings,
            &mut images,
        );
    }

    artifact_risk.emit_warnings(&mut warnings);

    if declared_document_lang.is_none()
        && let Some(inferred_lang) =
            super::pages::infer_document_language_tag(&extracted_document_chars)
    {
        for primitive in &mut primitives {
            if let PrimitiveKind::Text {
                lang, lang_origin, ..
            } = &mut primitive.kind
                && lang.is_none()
            {
                *lang = Some(inferred_lang.clone());
                *lang_origin = Some(ValueOrigin::Estimated);
            }
        }
    }

    let metadata = metadata::document_metadata(&doc, file_size, page_dimensions);

    Ok(DecodeResult {
        metadata,
        primitives,
        warnings,
        images,
    })
}

/// Extract raster images for a single PDF page onto the dedicated images
/// channel, preserving tagged-PDF alt-text bindings when available.
///
/// This is intentionally non-invasive — it does NOT touch `primitives`, so the
/// text / markdown / JSON outputs stay byte-identical to their pre-Brick-B
/// baselines. Images flow through
/// [`crate::api::Document::images`] / [`crate::api::Page::images`].
fn extract_page_images(
    doc: &PdfDocument,
    page_num: u32,
    page_dims: &PageDimensions,
    resources: &Object,
    tagged_context: &super::tagged::TaggedPdfContext,
    warnings: &mut Vec<Warning>,
    images: &mut Vec<ExtractedImage>,
) {
    let pdf_images = match doc.extract_images(page_num as usize) {
        Ok(imgs) => imgs,
        Err(err) => {
            warnings.push(Warning {
                kind: WarningKind::PartialExtraction,
                message: format!("Failed to extract images on this page: {}", err),
                page: Some(page_num),
            });
            return;
        }
    };

    if pdf_images.is_empty() {
        return;
    }

    let appearances = scan_page_image_appearances(doc, page_num, resources, warnings);
    let page_ctx = tagged_context.page_context(page_num);
    let raw_images: Vec<RawImage> = convert_images(
        &pdf_images,
        page_ctx,
        appearances.as_deref(),
        page_num,
        warnings,
    );

    for raw in raw_images {
        let bbox = page_dims.normalize_bbox(
            raw.raw_x,
            raw.raw_y,
            raw.raw_width,
            raw.raw_height,
            /* flip_y = */ true,
        );
        images.push(ExtractedImage {
            page: page_num,
            bbox,
            format: raw.format,
            data: raw.data.into(),
            alt_text: raw.alt_text,
        });
    }
}
