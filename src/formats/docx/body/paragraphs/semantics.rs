use std::collections::HashMap;

use crate::error::{Warning, WarningKind};
use crate::model::{HintKind, SemanticHint};

use super::super::state::{DocxWarningContext, HeadingLevelOrigin, ScopedIssueKind};
use super::super::warnings::{push_unique_warning, record_scoped_issue_summary};
use super::super::{ParagraphContext, ResolvedStyle};

/// Outline levels 0 to 8 are headings 1 to 9. A higher one is explicitly body
/// text, whatever the style is called.
fn detect_heading_level(
    para: &ParagraphContext,
    style: Option<&ResolvedStyle>,
) -> Option<(u8, HeadingLevelOrigin)> {
    if let Some(level) = para
        .outline_level
        .or(style.and_then(|style| style.outline_level))
    {
        return (level <= 8).then(|| (level + 1, HeadingLevelOrigin::OutlineLevel));
    }

    let name = style?.name.to_ascii_lowercase();
    if !name.starts_with("heading") && !name.starts_with("titre") {
        return None;
    }
    name.chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse::<u8>()
        .ok()
        .filter(|level| (1..=9).contains(level))
        .map(|level| (level, HeadingLevelOrigin::StyleNameHeuristic))
}

/// The list a paragraph belongs to, from its own properties or its style.
pub(in super::super) fn list_reference<'a>(
    para: &'a ParagraphContext,
    style: Option<&'a ResolvedStyle>,
) -> Option<(&'a str, u8)> {
    let num_id = para
        .num_id
        .as_deref()
        .or_else(|| style?.num_id.as_deref())
        .filter(|id| *id != "0")?;
    let level = para
        .num_level
        .or_else(|| style?.num_level)
        .unwrap_or_default();
    Some((num_id, level))
}

pub(super) fn resolve_docx_paragraph_role(
    para: &ParagraphContext,
    styles: &HashMap<String, ResolvedStyle>,
    warning_scope_key: &str,
    warning_scope: &str,
    warning_ctx: &mut DocxWarningContext<'_>,
    warn_on_degradations: bool,
) -> SemanticHint {
    let style = para.style_id.as_ref().and_then(|id| styles.get(id));
    if warn_on_degradations
        && let Some(style_id) = &para.style_id
        && style.is_none()
    {
        push_unique_warning(
            warning_ctx.warnings,
            warning_ctx.warning_dedup_keys,
            format!("unknown_style:{warning_scope_key}:{style_id}"),
            Warning {
                kind: WarningKind::UnresolvedStyle,
                message: format!(
                    "DOCX {} paragraph references unknown style '{}'",
                    warning_scope, style_id
                ),
                page: Some(warning_ctx.current_page),
            },
        );
        record_scoped_issue_summary(
            warning_ctx.scoped_issue_summaries,
            warning_scope_key,
            warning_scope,
            warning_ctx.current_page,
            ScopedIssueKind::UnresolvedStyle,
        );
    }

    let heading_detection = detect_heading_level(para, style);
    if warn_on_degradations
        && let (Some(style), Some((level, HeadingLevelOrigin::StyleNameHeuristic))) =
            (style, heading_detection)
    {
        push_unique_warning(
            warning_ctx.warnings,
            warning_ctx.warning_dedup_keys,
            format!(
                "heading_style_heuristic:{warning_scope_key}:{}:{}:{level}",
                style.style_id, style.name
            ),
            Warning {
                kind: WarningKind::HeuristicInference,
                message: format!(
                    "DOCX {} paragraph style '{}' ('{}') was promoted to Heading {} via style-name heuristic because outlineLvl is absent",
                    warning_scope, style.style_id, style.name, level
                ),
                page: Some(warning_ctx.current_page),
            },
        );
        record_scoped_issue_summary(
            warning_ctx.scoped_issue_summaries,
            warning_scope_key,
            warning_scope,
            warning_ctx.current_page,
            ScopedIssueKind::HeadingStyleHeuristic,
        );
    }

    // A numbered heading is a heading: its number is part of the outline.
    let role = match (heading_detection, para.list_position) {
        (Some((level, _)), _) => HintKind::Heading { level },
        (None, Some(position)) => HintKind::ListItem {
            depth: position.depth,
            ordered: position.is_ordered,
            list_group: Some(position.group),
            number: position.number,
        },
        (None, None) => HintKind::Paragraph,
    };
    SemanticHint::from_format(role)
}
