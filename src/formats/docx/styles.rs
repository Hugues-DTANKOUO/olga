//! DOCX style parsing and inheritance resolution.

use std::collections::HashMap;
use std::io::Cursor;

use quick_xml::events::Event;
use quick_xml::reader::Reader;

use crate::error::{Warning, WarningKind};
use crate::formats::package::decode_xml;
use crate::formats::xml_utils::{attr, bool_attr, local_name};

use super::rels::read_zip_entry_opt;
use super::types::{DocxPackageIssueCounts, ResolvedStyle};

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

pub(crate) fn parse_styles(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    path: &str,
    warnings: &mut Vec<Warning>,
    package_issue_counts: &mut DocxPackageIssueCounts,
) -> HashMap<String, ResolvedStyle> {
    let mut styles: HashMap<String, ResolvedStyle> = HashMap::new();

    let xml = match read_zip_entry_opt(archive, path) {
        Some(x) => x,
        None => {
            warnings.push(Warning {
                kind: WarningKind::MissingPart,
                message: format!(
                    "Optional style part missing: {path}. Paragraphs will use decoder defaults."
                ),
                page: None,
            });
            return styles;
        }
    };

    // First pass: parse raw styles.
    let raw_styles = parse_raw_styles(&xml, warnings, package_issue_counts);

    // Second pass: resolve inheritance.
    let style_ids: Vec<String> = raw_styles.keys().cloned().collect();
    for id in &style_ids {
        let resolved = resolve_style_internal(id, &raw_styles, 0, warnings, package_issue_counts);
        styles.insert(id.clone(), resolved);
    }

    styles
}

// ---------------------------------------------------------------------------
// Raw style parsing
// ---------------------------------------------------------------------------

fn parse_raw_styles(
    xml: &[u8],
    warnings: &mut Vec<Warning>,
    package_issue_counts: &mut DocxPackageIssueCounts,
) -> HashMap<String, ResolvedStyle> {
    let mut styles = HashMap::new();
    let xml = decode_xml(xml);
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().expand_empty_elements = true;

    let mut current_style: Option<ResolvedStyle> = None;
    let mut in_rpr = false;
    let mut in_ppr = false;
    // Inside `*PrChange`, which holds the properties before a tracked change.
    let mut superseded_depth = 0_u32;

    loop {
        match reader.read_event() {
            Ok(Event::Start(_)) if superseded_depth > 0 => superseded_depth += 1,
            Ok(Event::End(_)) if superseded_depth > 0 => superseded_depth -= 1,
            Ok(Event::Start(ref e)) => {
                let name = local_name(e.name());
                if name == "style" {
                    current_style = Some(ResolvedStyle {
                        style_id: attr(e, "styleId").unwrap_or_default(),
                        ..Default::default()
                    });
                    continue;
                }
                let Some(style) = &mut current_style else {
                    continue;
                };
                match name {
                    _ if name.ends_with("PrChange") => superseded_depth = 1,
                    "rPr" => in_rpr = true,
                    "pPr" => in_ppr = true,
                    "name" => style.name = attr(e, "val").unwrap_or_default(),
                    "basedOn" => style.based_on = attr(e, "val"),
                    "b" if in_rpr => style.is_bold = Some(bool_attr(e, true)),
                    "i" if in_rpr => style.is_italic = Some(bool_attr(e, true)),
                    "sz" if in_rpr => {
                        style.font_size_half_pt = attr(e, "val").and_then(|v| v.parse().ok());
                    }
                    "rFonts" if in_rpr => {
                        style.font_name = ["ascii", "hAnsi", "cs"]
                            .into_iter()
                            .find_map(|script| attr(e, script));
                    }
                    "color" if in_rpr => style.color = attr(e, "val"),
                    "outlineLvl" if in_ppr => {
                        style.outline_level = attr(e, "val").and_then(|v| v.parse().ok());
                    }
                    "numId" if in_ppr => style.num_id = attr(e, "val"),
                    "ilvl" if in_ppr => {
                        style.num_level = attr(e, "val").and_then(|v| v.parse().ok());
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let qn = e.name();
                let name = local_name(qn);
                match name {
                    "style" => {
                        if let Some(style) = current_style.take()
                            && !style.style_id.is_empty()
                        {
                            styles.insert(style.style_id.clone(), style);
                        }
                    }
                    "rPr" => in_rpr = false,
                    "pPr" => in_ppr = false,
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                package_issue_counts.malformed_auxiliary_xml_files += 1;
                warnings.push(Warning {
                    kind: WarningKind::MalformedContent,
                    message: format!("XML parse error in styles.xml: {}", e),
                    page: None,
                });
                break;
            }
            _ => {}
        }
    }

    styles
}

// ---------------------------------------------------------------------------
// Inheritance resolution
// ---------------------------------------------------------------------------

/// Maximum style inheritance depth to prevent infinite loops on circular references.
const MAX_STYLE_DEPTH: usize = 10;

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn resolve_style(
    id: &str,
    raw: &HashMap<String, ResolvedStyle>,
    depth: usize,
) -> ResolvedStyle {
    let mut warnings = Vec::new();
    let mut package_issue_counts = DocxPackageIssueCounts::default();
    resolve_style_internal(id, raw, depth, &mut warnings, &mut package_issue_counts)
}

fn resolve_style_internal(
    id: &str,
    raw: &HashMap<String, ResolvedStyle>,
    depth: usize,
    warnings: &mut Vec<Warning>,
    package_issue_counts: &mut DocxPackageIssueCounts,
) -> ResolvedStyle {
    if depth > MAX_STYLE_DEPTH {
        package_issue_counts.circular_style_chains += 1;
        warnings.push(Warning {
            kind: WarningKind::UnresolvedStyle,
            message: format!(
                "Style inheritance depth exceeded ({}) resolving '{}' — possible circular reference",
                MAX_STYLE_DEPTH, id
            ),
            page: None,
        });
        return ResolvedStyle::default();
    }

    let style = match raw.get(id) {
        Some(s) => s.clone(),
        None => {
            package_issue_counts.missing_style_definitions += 1;
            warnings.push(Warning {
                kind: WarningKind::UnresolvedStyle,
                message: format!("Style '{}' referenced but not defined in styles.xml", id),
                page: None,
            });
            return ResolvedStyle::default();
        }
    };

    if let Some(ref parent_id) = style.based_on {
        let parent =
            resolve_style_internal(parent_id, raw, depth + 1, warnings, package_issue_counts);
        ResolvedStyle {
            name: style.name.clone(),
            style_id: style.style_id.clone(),
            font_size_half_pt: style.font_size_half_pt.or(parent.font_size_half_pt),
            font_name: style.font_name.clone().or(parent.font_name),
            is_bold: style.is_bold.or(parent.is_bold),
            is_italic: style.is_italic.or(parent.is_italic),
            color: style.color.clone().or(parent.color),
            outline_level: style.outline_level.or(parent.outline_level),
            num_id: style.num_id.clone().or(parent.num_id),
            num_level: style.num_level.or(parent.num_level),
            based_on: style.based_on.clone(),
        }
    } else {
        style
    }
}
