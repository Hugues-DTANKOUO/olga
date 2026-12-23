use super::*;

pub(super) fn finish_run(flow: &mut Flow) {
    if let (Some(run), Some(para)) = (flow.run.take(), &mut flow.para)
        && !run.text.is_empty()
    {
        para.runs.push(run);
    }
    flow.in_rpr = false;
    flow.in_t = false;
}

/// Emit the open paragraph, if any, and leave it.
pub(crate) fn finish_paragraph<S: PrimitiveSink>(
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    finish_run(&mut state.flow);
    state.flow.in_ppr = false;
    if let Some(mut para) = state.flow.para.take() {
        emit_paragraph_so_far(&mut para, state, ctx);
    }
}

/// Move to the next page. What the paragraph holds so far stays on this one.
pub(super) fn break_page<S: PrimitiveSink>(
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    if let Some(mut para) = state.flow.para.take() {
        if let Some(run) = &mut state.flow.run {
            let text = std::mem::take(&mut run.text);
            para.runs.push(RunContext {
                text,
                ..run.clone()
            });
        }
        if para.has_text() || !para.pending_media.is_empty() {
            emit_paragraph_so_far(&mut para, state, ctx);
            para.runs.clear();
            para.footnote_refs.clear();
            para.comment_refs.clear();
            para.is_continued = true;
            // The rest of a list item is not another item.
            para.list_position = None;
        }
        state.flow.para = Some(para);
    }
    *ctx.current_page = ctx.current_page.saturating_add(1);
    *ctx.y_position = 0.0;
}

fn emit_paragraph_so_far<S: PrimitiveSink>(
    para: &mut ParagraphContext,
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    finalize_cell(state, ctx);
    if !para.is_continued {
        locate_in_list(para, state, ctx);
    }
    emit_pending_paragraph_media(
        para,
        ctx.styles,
        &mut state.table_stack,
        ctx.primitives,
        ctx.part_ctx,
        *ctx.current_page,
        ctx.warnings,
        &mut state.warning_dedup_keys,
        &mut state.media_ambiguity_summaries,
        &mut state.scoped_issue_summaries,
    );
    emit_paragraph(
        para,
        ctx.styles,
        &mut state.table_stack,
        ctx.primitives,
        ctx.source_order,
        ctx.current_page,
        ctx.y_position,
        ctx.part_ctx,
        ctx.warnings,
        &mut state.warning_dedup_keys,
        &mut state.scoped_issue_summaries,
    );
    *ctx.y_position += Y_STEP;
}

fn locate_in_list<S: PrimitiveSink>(
    para: &mut ParagraphContext,
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    let style = para.style_id.as_ref().and_then(|id| ctx.styles.get(id));
    let Some((num_id, level)) = list_reference(para, style) else {
        return;
    };
    let position = state.list_counters.advance(ctx.numbering, num_id, level);
    if position.is_none() {
        let (key, location) = docx_warning_scope(
            &state.table_stack,
            ctx.part_ctx,
            para.story_id.as_deref(),
            *ctx.current_page,
        );
        warn_unresolved_docx_numbering(
            num_id,
            level,
            WarningScopeRef {
                key: &key,
                location: &location,
            },
            &mut DocxWarningContext {
                warnings: ctx.warnings,
                current_page: *ctx.current_page,
                scoped_issue_summaries: &mut state.scoped_issue_summaries,
                warning_dedup_keys: &mut state.warning_dedup_keys,
            },
        );
    }
    para.list_position = position;
}

pub(super) fn finalize_cell<S: PrimitiveSink>(
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    finalize_active_table_cell_properties(
        &mut state.table_stack,
        ctx.part_ctx,
        state.current_story_id.as_deref(),
        *ctx.current_page,
        ctx.warnings,
        &mut state.scoped_issue_summaries,
        &mut state.warning_dedup_keys,
    );
}
