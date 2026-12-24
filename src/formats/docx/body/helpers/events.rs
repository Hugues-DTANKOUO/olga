use std::collections::{BTreeMap, HashSet};

use quick_xml::events::BytesStart;

use crate::error::{Warning, WarningKind};
use crate::formats::xml_utils::{attr_value, local_name};

use super::super::paragraphs::{capture_docx_drawing_alt_text, capture_docx_drawing_link};
use super::super::state::{
    CellFinalizeWarningScope, DocxWarningContext, DrawingContext, FlattenedTableContext,
    ScopedIssueKind, ScopedIssueSummary, WarningScopeRef,
};
use super::super::tables::{FlatteningSummary, TableStack};
use super::super::warnings::{
    docx_story_scope_location, docx_warning_scope, docx_warning_scope_location,
    media_ambiguity_story_scope, record_scoped_issue_summary,
};
use super::super::{PartContext, Relationship};
use super::context::story_id_from_element;

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_docx_table_start(
    table_stack: &mut TableStack,
    flattening_summaries: &mut BTreeMap<(u32, u32, u32), FlatteningSummary>,
    warnings: &mut Vec<Warning>,
    warning_dedup_keys: &mut HashSet<String>,
    part_ctx: PartContext,
    current_story_id: Option<&str>,
    current_page: u32,
    next_table_id: &mut u32,
) {
    let nested_table_context: Option<Vec<FlattenedTableContext>> = table_stack
        .last()
        .and_then(|table| table.current_flattened_child_context());
    if let Some((row, col)) = table_stack.last().and_then(|table| table.current_cell()) {
        let story_location = docx_story_scope_location(part_ctx, current_story_id, current_page);
        super::super::warnings::push_unique_warning(
            warnings,
            warning_dedup_keys,
            format!("nested_table_flattened:{story_location}:{row}:{col}"),
            Warning {
                kind: WarningKind::PartialExtraction,
                message: format!(
                    "DOCX {} table cell ({}, {}) contains a nested table, which is extracted as a table of its own",
                    story_location, row, col
                ),
                page: Some(current_page),
            },
        );
    }
    if let Some(root_context) = nested_table_context
        .as_ref()
        .and_then(|contexts| contexts.first())
    {
        let key = (root_context.table_id, root_context.row, root_context.col);
        let summary = flattening_summaries
            .entry(key)
            .or_insert(FlatteningSummary {
                location: format!(
                    "{} table cell ({}, {})",
                    docx_story_scope_location(part_ctx, current_story_id, current_page),
                    root_context.row,
                    root_context.col
                ),
                page: current_page,
                nested_table_count: 0,
                max_depth: 0,
            });
        summary.nested_table_count += 1;
        summary.max_depth = summary.max_depth.max(table_stack.depth());
    }

    let table_id = *next_table_id;
    *next_table_id += 1;
    table_stack.open(table_id, nested_table_context.unwrap_or_default());
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_docx_hyperlink_start(
    e: &BytesStart<'_>,
    rels: &std::collections::HashMap<String, Relationship>,
    table_stack: &TableStack,
    part_ctx: PartContext,
    current_story_id: Option<&str>,
    current_page: u32,
    hyperlink_url: &mut Option<String>,
    warnings: &mut Vec<Warning>,
    scoped_issue_summaries: &mut BTreeMap<String, ScopedIssueSummary>,
) {
    for attr in e.attributes().flatten() {
        let k = local_name(attr.key);
        if k == "id" {
            let rid = attr_value(&attr);
            if let Some(rel) = rels.get(&rid) {
                if rel.is_external {
                    *hyperlink_url = Some(rel.target.clone());
                } else {
                    let (scope_key, warning_scope) =
                        docx_warning_scope(table_stack, part_ctx, current_story_id, current_page);
                    warnings.push(Warning {
                        kind: WarningKind::PartialExtraction,
                        message: format!(
                            "DOCX {} references internal hyperlink relationship '{}' which is not surfaced as a link hint",
                            warning_scope, rid
                        ),
                        page: Some(current_page),
                    });
                    record_scoped_issue_summary(
                        scoped_issue_summaries,
                        &scope_key,
                        &warning_scope,
                        current_page,
                        ScopedIssueKind::InternalRelationshipNotSurfaced,
                    );
                }
            } else {
                let (scope_key, warning_scope) =
                    docx_warning_scope(table_stack, part_ctx, current_story_id, current_page);
                warnings.push(Warning {
                    kind: WarningKind::UnresolvedRelationship,
                    message: format!(
                        "DOCX {} references hyperlink relationship '{}' which was not found in document relationships",
                        warning_scope, rid
                    ),
                    page: Some(current_page),
                });
                record_scoped_issue_summary(
                    scoped_issue_summaries,
                    &scope_key,
                    &warning_scope,
                    current_page,
                    ScopedIssueKind::UnresolvedRelationship,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_docx_tracked_change_start(
    name: &str,
    table_stack: &TableStack,
    part_ctx: PartContext,
    current_story_id: Option<&str>,
    current_page: u32,
    warnings: &mut Vec<Warning>,
    scoped_issue_summaries: &mut BTreeMap<String, ScopedIssueSummary>,
) {
    let (message, issue_kind) = match name {
        "del" => (
            "skipped a deletion (tracked change)",
            ScopedIssueKind::TrackedDeletionSkipped,
        ),
        "moveFrom" => (
            "skipped the former place of moved text (tracked change)",
            ScopedIssueKind::TrackedDeletionSkipped,
        ),
        "moveTo" => (
            "accepted moved text at its new place (tracked change)",
            ScopedIssueKind::TrackedInsertionAccepted,
        ),
        _ => (
            "accepted an insertion (tracked change)",
            ScopedIssueKind::TrackedInsertionAccepted,
        ),
    };
    let (scope_key, warning_scope) =
        docx_warning_scope(table_stack, part_ctx, current_story_id, current_page);
    warnings.push(Warning {
        kind: WarningKind::TrackedChangeResolved,
        message: format!("DOCX {} {}", warning_scope, message),
        page: Some(current_page),
    });
    record_scoped_issue_summary(
        scoped_issue_summaries,
        &scope_key,
        &warning_scope,
        current_page,
        issue_kind,
    );
}

pub(crate) fn handle_docx_drawing_alt_text(
    current_drawing: Option<&mut DrawingContext>,
    e: &BytesStart<'_>,
) {
    if let Some(drawing) = current_drawing {
        capture_docx_drawing_alt_text(drawing, e);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_docx_drawing_hyperlink(
    current_drawing: Option<&mut DrawingContext>,
    e: &BytesStart<'_>,
    rels: &std::collections::HashMap<String, Relationship>,
    table_stack: &TableStack,
    part_ctx: PartContext,
    current_story_id: Option<&str>,
    current_page: u32,
    warnings: &mut Vec<Warning>,
    scoped_issue_summaries: &mut BTreeMap<String, ScopedIssueSummary>,
    warning_dedup_keys: &mut HashSet<String>,
) {
    let Some(drawing) = current_drawing else {
        return;
    };

    let (scope_key, warning_scope) =
        docx_warning_scope(table_stack, part_ctx, current_story_id, current_page);
    capture_docx_drawing_link(
        drawing,
        e,
        rels,
        warnings,
        current_page,
        &scope_key,
        &warning_scope,
        scoped_issue_summaries,
        warning_dedup_keys,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_docx_reference(
    para: &mut super::super::ParagraphContext,
    name: &str,
    e: &BytesStart<'_>,
    table_stack: &TableStack,
    part_ctx: PartContext,
    current_story_id: Option<&str>,
    current_page: u32,
    warnings: &mut Vec<Warning>,
    scoped_issue_summaries: &mut BTreeMap<String, ScopedIssueSummary>,
) {
    match name {
        "footnoteReference" | "endnoteReference" => {
            if let Some(id) = story_id_from_element(e) {
                para.footnote_refs.push(id);
            } else {
                let (scope_key, warning_scope) =
                    docx_warning_scope(table_stack, part_ctx, current_story_id, current_page);
                warnings.push(Warning {
                    kind: WarningKind::MalformedContent,
                    message: format!(
                        "DOCX {} contains a footnote/endnote reference missing w:id",
                        warning_scope
                    ),
                    page: Some(current_page),
                });
                record_scoped_issue_summary(
                    scoped_issue_summaries,
                    &scope_key,
                    &warning_scope,
                    current_page,
                    ScopedIssueKind::MissingReferenceId,
                );
            }
        }
        "commentReference" => {
            if let Some(id) = story_id_from_element(e) {
                para.comment_refs.push(id);
            } else {
                let (scope_key, warning_scope) =
                    docx_warning_scope(table_stack, part_ctx, current_story_id, current_page);
                warnings.push(Warning {
                    kind: WarningKind::MalformedContent,
                    message: format!(
                        "DOCX {} contains a comment reference missing w:id",
                        warning_scope
                    ),
                    page: Some(current_page),
                });
                record_scoped_issue_summary(
                    scoped_issue_summaries,
                    &scope_key,
                    &warning_scope,
                    current_page,
                    ScopedIssueKind::MissingReferenceId,
                );
            }
        }
        _ => {}
    }
}

pub(crate) fn finalize_active_table_cell_properties(
    table_stack: &mut TableStack,
    part_ctx: PartContext,
    current_story_id: Option<&str>,
    current_page: u32,
    warnings: &mut Vec<Warning>,
    scoped_issue_summaries: &mut BTreeMap<String, ScopedIssueSummary>,
    warning_dedup_keys: &mut HashSet<String>,
) {
    let warning_scope =
        docx_warning_scope_location(table_stack, part_ctx, current_story_id, current_page);
    let (summary_scope_key, summary_scope_location) =
        media_ambiguity_story_scope(part_ctx, current_story_id, current_page);
    if let Some(table) = table_stack.last_mut() {
        let mut warning_ctx = DocxWarningContext {
            warnings,
            current_page,
            scoped_issue_summaries,
            warning_dedup_keys,
        };
        table.finalize_current_cell_properties(
            &mut warning_ctx,
            CellFinalizeWarningScope {
                warning: WarningScopeRef {
                    key: &summary_scope_key,
                    location: &warning_scope,
                },
                summary: WarningScopeRef {
                    key: &summary_scope_key,
                    location: &summary_scope_location,
                },
            },
        );
    }
}
