use super::*;

pub(crate) fn handle_end_event<S: PrimitiveSink>(
    e: &BytesEnd<'_>,
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    let space = state.namespaces.close(e);
    if state.skip_depth > 0 {
        state.skip_depth -= 1;
        return;
    }

    let name = local_name(e.name());
    match space {
        Space::Word => end_word_element(name, state, ctx),
        Space::Compat if name == "AlternateContent" => {
            state.alternates.pop();
        }
        Space::Math => end_math_element(name, &mut state.flow, ctx.styles),
        _ => {}
    }
}

fn end_math_element(name: &str, flow: &mut Flow, styles: &HashMap<String, ResolvedStyle>) {
    match name {
        "t" => flow.in_t = false,
        "oMath" => {
            if let (Some(math), Some(para)) = (flow.math.take(), &mut flow.para) {
                let mut run = start_docx_run_context(para, styles, flow.hyperlink_url.as_deref());
                run.text = math.into_text();
                para.runs.push(run);
            }
        }
        _ => {
            if let Some(math) = &mut flow.math {
                math.close(name);
            }
        }
    }
}

fn end_word_element<S: PrimitiveSink>(
    name: &str,
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    let flow = &mut state.flow;
    match name {
        "r" => finish_run(flow),
        "rPr" => flow.in_rpr = false,
        "t" => flow.in_t = false,
        "pPr" => flow.in_ppr = false,
        "trPr" => flow.in_trpr = false,
        "tcPr" => {
            flow.in_tcpr = false;
            finalize_cell(state, ctx);
        }
        "p" => finish_paragraph(state, ctx),
        "tr" => {
            if let Some(table) = state.table_stack.last_mut() {
                table.finish_row();
            }
        }
        "tc" => {
            if let Some(table) = state.table_stack.last_mut() {
                table.finish_cell();
            }
        }
        "tbl" => state.table_stack.close(ctx.primitives),
        "hyperlink" => flow.hyperlink_url = None,
        "drawing" | "pict" | "object" => flow.drawing = None,
        "txbxContent" => {
            finish_paragraph(state, ctx);
            if let Some(outer) = state.outer_flows.pop() {
                state.flow = outer;
            }
        }
        "footnote" | "endnote" | "comment"
            if matches!(
                ctx.part_ctx,
                PartContext::Footnotes | PartContext::Endnotes | PartContext::Comments
            ) =>
        {
            state.current_story_id = None;
        }
        _ => {}
    }
}
