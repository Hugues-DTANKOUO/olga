use std::collections::HashMap;

use quick_xml::events::BytesStart;

use crate::formats::xml_utils::{attr, bool_attr, parse_hex_color};
use crate::model::{Primitive, SemanticHint, TextDirection};

use super::super::super::types::{ParagraphAlignment, ParagraphContext, ResolvedStyle, RunContext};
use super::super::tables::{TableStack, VerticalMergeRole};

pub(crate) fn story_id_from_element(e: &BytesStart<'_>) -> Option<String> {
    attr(e, "id")
}

pub(crate) fn push_hint_once(prim: &mut Primitive, hint: SemanticHint) {
    if !prim.hints.contains(&hint) {
        prim.hints.push(hint);
    }
}

pub(crate) fn start_docx_paragraph_context(
    current_story_id: Option<&str>,
    in_textbox: bool,
) -> ParagraphContext {
    ParagraphContext {
        story_id: current_story_id.map(str::to_string),
        in_textbox,
        ..Default::default()
    }
}

pub(crate) fn start_docx_run_context(
    para: &ParagraphContext,
    styles: &HashMap<String, ResolvedStyle>,
    hyperlink_url: Option<&str>,
) -> RunContext {
    let style = para.style_id.as_ref().and_then(|id| styles.get(id));

    RunContext {
        font_size: style
            .and_then(|s| s.font_size_half_pt)
            .map(|hp| hp as f32 / 2.0)
            .unwrap_or(11.0),
        font_name: style
            .and_then(|s| s.font_name.clone())
            .unwrap_or_else(|| "Calibri".to_string()),
        is_bold: style.and_then(|s| s.is_bold).unwrap_or(false),
        is_italic: style.and_then(|s| s.is_italic).unwrap_or(false),
        color: style
            .and_then(|s| s.color.as_ref())
            .and_then(|c| parse_hex_color(c)),
        text_direction: if para.is_bidi {
            TextDirection::RightToLeft
        } else {
            TextDirection::LeftToRight
        },
        hyperlink_url: hyperlink_url.map(str::to_string),
        ..Default::default()
    }
}

fn number_attr<T: std::str::FromStr>(e: &BytesStart<'_>) -> Option<T> {
    attr(e, "val")?.parse().ok()
}

/// Apply a property of `w:tcPr`.
pub(crate) fn apply_docx_cell_property(
    table_stack: &mut TableStack,
    name: &str,
    e: &BytesStart<'_>,
) {
    let Some(table) = table_stack.last_mut() else {
        return;
    };
    match name {
        "gridSpan" => {
            if let Some(span) = number_attr(e) {
                table.set_current_colspan(span);
            }
        }
        "vMerge" => table.set_vertical_merge_role(match attr(e, "val").as_deref() {
            Some("restart") => VerticalMergeRole::Restart,
            _ => VerticalMergeRole::Continue,
        }),
        _ => {}
    }
}

/// Apply a property of `w:trPr`.
pub(crate) fn apply_docx_row_property(
    table_stack: &mut TableStack,
    name: &str,
    e: &BytesStart<'_>,
) {
    let Some(table) = table_stack.last_mut() else {
        return;
    };
    match name {
        "tblHeader" => table.note_header_row(bool_attr(e, true)),
        "gridBefore" => {
            if let Some(columns) = number_attr(e) {
                table.skip_columns(columns);
            }
        }
        _ => {}
    }
}

pub(crate) fn apply_docx_paragraph_property(
    para: &mut ParagraphContext,
    name: &str,
    e: &BytesStart<'_>,
) {
    match name {
        "pStyle" => para.style_id = attr(e, "val"),
        "outlineLvl" => para.outline_level = number_attr(e),
        "numId" => para.num_id = attr(e, "val"),
        "ilvl" => para.num_level = number_attr(e),
        "bidi" => para.is_bidi = bool_attr(e, true),
        "jc" => {
            para.alignment = match attr(e, "val").as_deref() {
                Some("center") => ParagraphAlignment::Center,
                Some("right" | "end") => ParagraphAlignment::Right,
                Some("both" | "distribute") => ParagraphAlignment::Both,
                _ => ParagraphAlignment::Left,
            };
        }
        _ => {}
    }
}

pub(crate) fn apply_docx_run_property(run: &mut RunContext, name: &str, e: &BytesStart<'_>) {
    match name {
        "b" => run.is_bold = bool_attr(e, true),
        "i" => run.is_italic = bool_attr(e, true),
        "sz" => {
            if let Some(half_points) = number_attr::<u32>(e) {
                run.font_size = match half_points {
                    0 => 11.0,
                    _ => half_points as f32 / 2.0,
                };
            }
        }
        "rFonts" => {
            if let Some(font) = ["ascii", "hAnsi", "cs"]
                .into_iter()
                .find_map(|script| attr(e, script))
            {
                run.font_name = font;
            }
        }
        "color" => run.color = attr(e, "val").and_then(|color| parse_hex_color(&color)),
        "rtl" => {
            run.text_direction = if bool_attr(e, true) {
                TextDirection::RightToLeft
            } else {
                TextDirection::LeftToRight
            };
        }
        "lang" => {
            if let Some(lang) = ["val", "bidi", "eastAsia"]
                .into_iter()
                .find_map(|script| attr(e, script))
            {
                run.lang = Some(lang);
            }
        }
        _ => {}
    }
}
