#[path = "events/end.rs"]
mod end;
#[path = "events/paragraph.rs"]
mod paragraph;
#[path = "events/start.rs"]
mod start;

use std::borrow::Cow;
use std::collections::HashMap;

use quick_xml::events::{BytesEnd, BytesStart};
use unicode_normalization::UnicodeNormalization;

use crate::error::{Warning, WarningKind};
use crate::formats::xml_utils::*;
use crate::pipeline::PrimitiveSink;

use super::super::namespaces::Space;
use super::super::numbering::Numbering;
use super::super::rels::PartMedia;
use super::super::symbols::symbol_char;
use super::super::types::*;
use super::helpers::{
    apply_docx_cell_property, apply_docx_paragraph_property, apply_docx_row_property,
    apply_docx_run_property, finalize_active_table_cell_properties, handle_docx_drawing_alt_text,
    handle_docx_drawing_hyperlink, handle_docx_hyperlink_start, handle_docx_reference,
    handle_docx_table_start, handle_docx_tracked_change_start, start_docx_paragraph_context,
    start_docx_run_context, story_id_from_element,
};
use super::math::MathText;
use super::media::{emit_docx_image_for_relationship, emit_docx_ole_object};
use super::paragraphs::{emit_paragraph, emit_pending_paragraph_media, list_reference};
use super::state::{BodyParserState, DocxWarningContext, DrawingContext, Flow, WarningScopeRef};
use super::tables::ActiveTableState;
use super::warnings::{
    docx_warning_scope, docx_warning_scope_location, warn_unresolved_docx_numbering,
};

use paragraph::{break_page, finalize_cell, finish_run};

pub(super) use end::handle_end_event;
pub(super) use paragraph::finish_paragraph;
pub(super) use start::handle_start_event;

pub(super) const Y_STEP: f32 = 0.02;

pub(super) struct BodyEventContext<'a, S: PrimitiveSink> {
    pub(super) styles: &'a HashMap<String, ResolvedStyle>,
    pub(super) numbering: &'a Numbering,
    pub(super) rels: &'a HashMap<String, Relationship>,
    pub(super) media: &'a PartMedia,
    pub(super) primitives: &'a mut S,
    pub(super) source_order: &'a mut u64,
    pub(super) current_page: &'a mut u32,
    pub(super) y_position: &'a mut f32,
    pub(super) next_table_id: &'a mut u32,
    pub(super) warnings: &'a mut Vec<Warning>,
    pub(super) part_ctx: PartContext,
}

/// Add text to the run or equation being read.
pub(super) fn handle_text(text: &str, state: &mut BodyParserState) {
    let flow = &mut state.flow;
    if !flow.in_t || state.skip_depth > 0 {
        return;
    }
    let text: Cow<'_, str> = if text.is_ascii() {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    };
    if let Some(math) = &mut flow.math {
        math.push(&text);
    } else if let Some(run) = &mut flow.run {
        run.text.push_str(&text);
    }
}

pub(super) fn handle_xml_error(
    state: &BodyParserState,
    current_page: u32,
    part_ctx: PartContext,
    warnings: &mut Vec<Warning>,
    error: quick_xml::Error,
) {
    let warning_scope = docx_warning_scope_location(
        &state.table_stack,
        part_ctx,
        state.current_story_id.as_deref(),
        current_page,
    );
    warnings.push(Warning {
        kind: WarningKind::UnexpectedStructure,
        message: format!("DOCX {} XML parse error: {}", warning_scope, error),
        page: Some(current_page),
    });
}
