use super::*;

pub(crate) fn handle_start_event<S: PrimitiveSink>(
    e: &BytesStart<'_>,
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    let space = state.namespaces.open(e);
    if state.skip_depth > 0 {
        state.skip_depth += 1;
        return;
    }

    let name = local_name(e.name());
    match space {
        Space::Word => start_word_element(name, e, state, ctx),
        Space::Compat => start_alternate(name, e, state),
        Space::Math => start_math_element(name, e, state),
        Space::Understood | Space::Unknown => start_object_element(name, e, state, ctx),
    }
}

/// Take the first branch of `mc:AlternateContent` this decoder understands,
/// and skip the others: they are the same content for other readers.
fn start_alternate(name: &str, e: &BytesStart<'_>, state: &mut BodyParserState) {
    let is_understood = match name {
        "AlternateContent" => {
            state.alternates.push(false);
            return;
        }
        "Choice" => attr(e, "Requires").is_some_and(|prefixes| {
            prefixes
                .split_whitespace()
                .all(|prefix| state.namespaces.of_prefix(prefix) != Space::Unknown)
        }),
        "Fallback" => true,
        _ => return,
    };
    match state.alternates.last_mut() {
        Some(is_taken) if is_understood && !*is_taken => *is_taken = true,
        _ => state.skip_depth = 1,
    }
}

fn start_math_element(name: &str, e: &BytesStart<'_>, state: &mut BodyParserState) {
    let flow = &mut state.flow;
    if flow.para.is_none() {
        return;
    }
    match (name, &mut flow.math) {
        ("t", Some(_)) => flow.in_t = true,
        (_, Some(math)) => math.open(name, e),
        ("oMath", math) => *math = Some(MathText::default()),
        _ => {}
    }
}

fn start_word_element<S: PrimitiveSink>(
    name: &str,
    e: &BytesStart<'_>,
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    // `*PrChange` holds the properties from before a tracked change.
    if name.ends_with("PrChange") || name == "sectPr" {
        state.skip_depth = 1;
        return;
    }

    let flow = &mut state.flow;
    if flow.in_rpr {
        if let Some(run) = &mut flow.run {
            apply_docx_run_property(run, name, e);
        }
        return;
    }
    if flow.in_ppr {
        if let Some(para) = &mut flow.para {
            apply_docx_paragraph_property(para, name, e);
        }
        return;
    }
    if flow.in_tcpr {
        apply_docx_cell_property(&mut state.table_stack, name, e);
        return;
    }
    if flow.in_trpr {
        apply_docx_row_property(&mut state.table_stack, name, e);
        return;
    }

    match name {
        "p" => {
            finish_paragraph(state, ctx);
            state.flow.para = Some(start_docx_paragraph_context(
                state.current_story_id.as_deref(),
                state.in_textbox(),
            ));
        }
        "pPr" => flow.in_ppr = flow.para.is_some(),
        "r" => {
            finish_run(flow);
            flow.run = flow.para.as_ref().map(|para| {
                start_docx_run_context(para, ctx.styles, flow.hyperlink_url.as_deref())
            });
        }
        "rPr" => flow.in_rpr = flow.run.is_some(),
        "t" => flow.in_t = flow.run.is_some(),
        "tab" | "ptab" => push_character(flow, '\t'),
        "cr" => push_character(flow, '\n'),
        "noBreakHyphen" => push_character(flow, '-'),
        "br" => match attr(e, "type").as_deref() {
            Some("page") => break_page(state, ctx),
            _ => push_character(flow, '\n'),
        },
        "sym" => {
            let code = attr(e, "char").and_then(|code| u32::from_str_radix(&code, 16).ok());
            if let Some(code) = code {
                let font = attr(e, "font").unwrap_or_default();
                push_character(flow, symbol_char(&font, code));
            }
        }
        "lastRenderedPageBreak" => {
            state.rendered_page_breaks = state.rendered_page_breaks.saturating_add(1);
        }
        "footnoteReference" | "endnoteReference" | "commentReference" => {
            if let Some(para) = &mut flow.para {
                handle_docx_reference(
                    para,
                    name,
                    e,
                    &state.table_stack,
                    ctx.part_ctx,
                    state.current_story_id.as_deref(),
                    *ctx.current_page,
                    ctx.warnings,
                    &mut state.scoped_issue_summaries,
                );
            }
        }
        "tbl" => handle_docx_table_start(
            &mut state.table_stack,
            &mut state.flattening_summaries,
            ctx.warnings,
            &mut state.warning_dedup_keys,
            ctx.part_ctx,
            state.current_story_id.as_deref(),
            *ctx.current_page,
            ctx.next_table_id,
        ),
        "gridCol" => with_table(state, ActiveTableState::note_grid_column),
        "tr" => with_table(state, ActiveTableState::start_row),
        "trPr" => flow.in_trpr = true,
        "tc" => with_table(state, ActiveTableState::start_cell),
        "tcPr" => flow.in_tcpr = true,
        "hyperlink" => handle_docx_hyperlink_start(
            e,
            ctx.rels,
            &state.table_stack,
            ctx.part_ctx,
            state.current_story_id.as_deref(),
            *ctx.current_page,
            &mut flow.hyperlink_url,
            ctx.warnings,
            &mut state.scoped_issue_summaries,
        ),
        "del" | "moveFrom" | "ins" | "moveTo" => {
            handle_docx_tracked_change_start(
                name,
                &state.table_stack,
                ctx.part_ctx,
                state.current_story_id.as_deref(),
                *ctx.current_page,
                ctx.warnings,
                &mut state.scoped_issue_summaries,
            );
            if matches!(name, "del" | "moveFrom") {
                state.skip_depth = 1;
            }
        }
        "txbxContent" => {
            let outer = std::mem::take(&mut state.flow);
            state.outer_flows.push(outer);
        }
        "footnote" | "endnote" | "comment"
            if matches!(
                ctx.part_ctx,
                PartContext::Footnotes | PartContext::Endnotes | PartContext::Comments
            ) =>
        {
            state.current_story_id = story_id_from_element(e);
        }
        "drawing" | "pict" | "object" => {
            flow.drawing = Some(DrawingContext {
                hyperlink_url: flow.hyperlink_url.clone(),
                ..Default::default()
            });
        }
        "altChunk" => warn_not_extracted("an embedded document (w:altChunk)", state, ctx),
        _ => start_object_element(name, e, state, ctx),
    }
}

fn with_table(state: &mut BodyParserState, apply: fn(&mut ActiveTableState)) {
    if let Some(table) = state.table_stack.last_mut() {
        apply(table);
    }
}

fn push_character(flow: &mut Flow, character: char) {
    if let Some(run) = &mut flow.run {
        run.text.push(character);
    }
}

/// Elements of the drawing, VML and OLE vocabularies.
fn start_object_element<S: PrimitiveSink>(
    name: &str,
    e: &BytesStart<'_>,
    state: &mut BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    match name {
        "docPr" => handle_docx_drawing_alt_text(state.flow.drawing.as_mut(), e),
        "shape" => {
            if let Some(drawing) = &mut state.flow.drawing {
                let alt = attr(e, "alt").filter(|alt| !alt.trim().is_empty());
                drawing.alt_text = drawing.alt_text.take().or(alt);
                drawing.hyperlink_url = drawing.hyperlink_url.take().or(attr(e, "href"));
            }
        }
        "hlinkClick" => handle_docx_drawing_hyperlink(
            state.flow.drawing.as_mut(),
            e,
            ctx.rels,
            &state.table_stack,
            ctx.part_ctx,
            state.current_story_id.as_deref(),
            *ctx.current_page,
            ctx.warnings,
            &mut state.scoped_issue_summaries,
            &mut state.warning_dedup_keys,
        ),
        "blip" | "imagedata" => {
            let reference = attr(e, if name == "blip" { "embed" } else { "id" });
            if let Some(relationship) = reference.filter(|id| !id.is_empty()) {
                let in_textbox = state.in_textbox();
                emit_docx_image_for_relationship(
                    &relationship,
                    ctx.media,
                    state.flow.drawing.as_mut(),
                    state.flow.para.as_mut(),
                    &mut state.table_stack,
                    ctx.primitives,
                    ctx.source_order,
                    *ctx.current_page,
                    ctx.y_position,
                    ctx.warnings,
                    ctx.part_ctx,
                    state.current_story_id.as_deref(),
                    in_textbox,
                    &mut state.warning_dedup_keys,
                    &mut state.scoped_issue_summaries,
                );
            }
        }
        "OLEObject" | "oleObj" => {
            let in_textbox = state.in_textbox();
            emit_docx_ole_object(
                state.flow.drawing.as_ref(),
                state.flow.para.as_mut(),
                &mut state.table_stack,
                ctx.primitives,
                ctx.source_order,
                *ctx.current_page,
                ctx.y_position,
                ctx.warnings,
                ctx.part_ctx,
                state.current_story_id.as_deref(),
                in_textbox,
                &mut state.warning_dedup_keys,
                &mut state.scoped_issue_summaries,
            );
        }
        "relIds" => warn_not_extracted("a SmartArt diagram", state, ctx),
        "chart" => warn_not_extracted("a chart", state, ctx),
        _ => {}
    }
}

fn warn_not_extracted<S: PrimitiveSink>(
    what: &str,
    state: &BodyParserState,
    ctx: &mut BodyEventContext<'_, S>,
) {
    let location = docx_warning_scope_location(
        &state.table_stack,
        ctx.part_ctx,
        state.current_story_id.as_deref(),
        *ctx.current_page,
    );
    ctx.warnings.push(Warning {
        kind: WarningKind::UnsupportedElement,
        message: format!("DOCX {location} contains {what} whose content was not extracted"),
        page: Some(*ctx.current_page),
    });
}
