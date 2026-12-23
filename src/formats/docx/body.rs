//! DOCX body XML streaming parser.
//!
//! This is the core parsing loop that streams through `word/document.xml` (and
//! secondary parts like headers/footers) to emit [`Primitive`]s with [`SemanticHint`]s.

#[path = "body/events.rs"]
mod events;
#[path = "body/helpers.rs"]
mod helpers;
#[path = "body/math.rs"]
mod math;
#[path = "body/media.rs"]
mod media;
#[path = "body/paragraphs.rs"]
mod paragraphs;
#[path = "body/state.rs"]
mod state;
#[path = "body/tables.rs"]
mod tables;
#[path = "body/warnings.rs"]
mod warnings;

use std::collections::HashMap;

use quick_xml::events::Event;
use quick_xml::reader::Reader;

use crate::error::Warning;
use crate::formats::package::decode_xml;
use crate::formats::xml_utils::resolve_general_ref;
use crate::pipeline::PrimitiveSink;

use self::events::{
    BodyEventContext, finish_paragraph, handle_end_event, handle_start_event, handle_text,
    handle_xml_error,
};
use self::state::BodyParserState;
use super::numbering::Numbering;
use super::rels::PartMedia;
use super::types::*;
use warnings::{
    emit_flattening_summary_warnings, emit_media_ambiguity_summary_warnings,
    emit_scoped_issue_summary_warnings,
};

// ---------------------------------------------------------------------------
// Body XML parsing (the main loop)
// ---------------------------------------------------------------------------

/// What reading a part tells about it beyond its primitives.
pub(crate) struct BodyOutcome {
    pub is_malformed: bool,
    /// `w:lastRenderedPageBreak` markers left by the last layout.
    pub rendered_page_breaks: u32,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_body_xml(
    xml: &[u8],
    styles: &HashMap<String, ResolvedStyle>,
    numbering: &Numbering,
    rels: &HashMap<String, Relationship>,
    media: &PartMedia,
    primitives: &mut impl PrimitiveSink,
    source_order: &mut u64,
    current_page: &mut u32,
    y_position: &mut f32,
    next_table_id: &mut u32,
    warnings: &mut Vec<Warning>,
    part_ctx: PartContext,
) -> BodyOutcome {
    let xml = decode_xml(xml);
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().expand_empty_elements = true;
    let mut state = BodyParserState::default();
    let mut is_malformed = false;
    let mut ctx = BodyEventContext {
        styles,
        numbering,
        rels,
        media,
        primitives,
        source_order,
        current_page,
        y_position,
        next_table_id,
        warnings,
        part_ctx,
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => handle_start_event(e, &mut state, &mut ctx),
            Ok(Event::Text(ref e)) => handle_text(e, &mut state),
            Ok(Event::CData(ref e)) => handle_text(e, &mut state),
            // DOCX defines no entity of its own, so unknown ones are dropped.
            Ok(Event::GeneralRef(ref e)) => {
                if let Some(character) = resolve_general_ref(e) {
                    handle_text(character.encode_utf8(&mut [0; 4]), &mut state);
                }
            }
            Ok(Event::End(ref e)) => handle_end_event(e, &mut state, &mut ctx),
            Ok(Event::Eof) => break,
            Err(e) => {
                is_malformed = true;
                handle_xml_error(&state, *ctx.current_page, part_ctx, ctx.warnings, e);
                break;
            }
            _ => {}
        }
    }

    // A part cut short still holds the paragraph and tables it was in.
    finish_paragraph(&mut state, &mut ctx);
    while let Some(outer) = state.outer_flows.pop() {
        state.flow = outer;
        finish_paragraph(&mut state, &mut ctx);
    }
    while state.table_stack.depth() > 0 {
        state.table_stack.close(ctx.primitives);
    }

    emit_flattening_summary_warnings(&state.flattening_summaries, warnings);
    emit_media_ambiguity_summary_warnings(&state.media_ambiguity_summaries, warnings);
    emit_scoped_issue_summary_warnings(&state.scoped_issue_summaries, warnings);

    BodyOutcome {
        is_malformed,
        rendered_page_breaks: state.rendered_page_breaks,
    }
}
