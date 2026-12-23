//! Workbook-level processing: locates the parts of a workbook and walks its
//! sheets.

use std::collections::HashMap;
use std::io::Cursor;

use crate::error::{IdpError, IdpResult, Warning, WarningKind};
use crate::formats::package::{Package, decode_xml};
use crate::pipeline::PrimitiveSink;

use self::emit::{Ordinals, emit_sheet};
use self::metadata::{
    parse_relationship_targets, parse_sheet_native_metadata, parse_workbook_sheet_descriptors,
    read_zip_entry_optional, read_zip_entry_raw, relationships_path_for_part,
    resolve_relationship_target,
};
use self::raw::read_sheet_cells;
use super::workbook_support::{
    WorkbookStyleProfile, parse_shared_strings, parse_style_profile, parse_workbook_date_1904,
};

mod emit;
mod metadata;
mod raw;

/// Most text extracted from one workbook.
///
/// Cells refer to shared strings by index, so a small file can ask for the
/// same long string a million times.
const MAX_TEXT_BYTES: usize = 512 << 20;

#[derive(Debug, Clone)]
struct SheetDescriptor {
    name: String,
    relationship_id: String,
}

#[derive(Debug, Clone)]
struct PendingSheetHyperlink {
    start_row: u32,
    start_col: u32,
    end_row: u32,
    end_col: u32,
    relationship_id: Option<String>,
    location: Option<String>,
}

/// What cells need from the workbook to be rendered.
#[derive(Debug, Default)]
struct WorkbookContext {
    shared_strings: Vec<String>,
    styles: WorkbookStyleProfile,
    date_1904: bool,
}

/// Process all sheets and emit Primitives. Returns the number of sheets.
pub(crate) fn process_sheets(
    data: &[u8],
    primitives: &mut impl PrimitiveSink,
    warnings: &mut Vec<Warning>,
) -> IdpResult<u32> {
    let mut archive = open_archive(data)?;
    let (workbook_path, workbook_xml) = find_workbook(&mut archive, warnings)?;
    let sheets = sheet_descriptors(&workbook_path, &workbook_xml)?;

    let rels_path = relationships_path_for_part(&workbook_path);
    let rels = read_zip_entry_raw(&mut archive, &rels_path, None, warnings).unwrap_or_default();
    let mut targets = |kind: &str| -> HashMap<String, String> {
        let mut targets = parse_relationship_targets(&rels, Some(kind)).unwrap_or_else(|e| {
            warnings.push(Warning {
                kind: WarningKind::MalformedContent,
                message: format!("Failed to parse {rels_path}: {e}"),
                page: None,
            });
            HashMap::new()
        });
        for target in targets.values_mut() {
            *target = resolve_relationship_target(&workbook_path, target);
        }
        targets
    };
    let worksheets = targets("/worksheet");
    let shared_strings = targets("/sharedStrings").into_values().next();
    let styles = targets("/styles").into_values().next();
    // Sheets that hold a chart or a dialog, and no cells.
    let mut without_cells = targets("/chartsheet");
    without_cells.extend(targets("/dialogsheet"));

    let shared_strings = shared_strings
        .unwrap_or_else(|| resolve_relationship_target(&workbook_path, "sharedStrings.xml"));
    let styles =
        styles.unwrap_or_else(|| resolve_relationship_target(&workbook_path, "styles.xml"));
    let workbook = WorkbookContext {
        shared_strings: load_part(
            &mut archive,
            &shared_strings,
            parse_shared_strings,
            warnings,
        ),
        styles: load_part(
            &mut archive,
            &styles,
            |xml, styles| {
                *styles = parse_style_profile(xml)?;
                Ok(())
            },
            warnings,
        ),
        date_1904: parse_workbook_date_1904(&workbook_xml),
    };

    let mut ordinals = Ordinals::default();
    let mut text_budget = MAX_TEXT_BYTES;
    for (page, sheet) in (0u32..).zip(&sheets) {
        let Some(path) = worksheets.get(&sheet.relationship_id) else {
            if !without_cells.contains_key(&sheet.relationship_id) {
                warnings.push(Warning {
                    kind: WarningKind::UnresolvedRelationship,
                    message: format!(
                        "Worksheet relationship '{}' for sheet '{}' could not be resolved",
                        sheet.relationship_id, sheet.name
                    ),
                    page: Some(page),
                });
            }
            continue;
        };
        let Some(xml) = read_zip_entry_raw(&mut archive, path, Some(page), warnings) else {
            warnings.push(Warning {
                kind: WarningKind::PartialExtraction,
                message: format!("Sheet '{}' has no readable content", sheet.name),
                page: Some(page),
            });
            continue;
        };
        let xml = decode_xml(&xml);
        let metadata = parse_sheet_native_metadata(
            &mut archive,
            &workbook_path,
            &sheet.name,
            path,
            &xml,
            page,
            warnings,
        );
        let cells = read_sheet_cells(
            &xml,
            &sheet.name,
            page,
            &workbook,
            &mut text_budget,
            warnings,
        );
        emit_sheet(
            page,
            &sheet.name,
            metadata,
            cells,
            &mut ordinals,
            primitives,
            warnings,
        );
    }

    Ok(sheets.len() as u32)
}

pub(crate) fn inspect_workbook_sheet_count(data: &[u8]) -> IdpResult<u32> {
    let mut archive = open_archive(data)?;
    let (path, xml) = find_workbook(&mut archive, &mut Vec::new())?;
    Ok(sheet_descriptors(&path, &xml)?.len() as u32)
}

fn open_archive(data: &[u8]) -> IdpResult<Package<'_>> {
    zip::ZipArchive::new(Cursor::new(data))
        .map_err(|e| IdpError::UnsupportedFormat(format!("Not a valid XLSX ZIP: {e}")))
}

/// Locate and read the workbook part.
///
/// Its usual name is a convention: the package relationships are what names it.
fn find_workbook(
    archive: &mut Package<'_>,
    warnings: &mut Vec<Warning>,
) -> IdpResult<(String, Vec<u8>)> {
    const USUAL_PATH: &str = "xl/workbook.xml";
    let declared = read_zip_entry_optional(archive, "_rels/.rels", None, warnings)
        .and_then(|rels| parse_relationship_targets(&rels, Some("/officeDocument")).ok())
        .and_then(|targets| targets.into_values().next())
        .map(|target| resolve_relationship_target("", &target));
    for path in declared.into_iter().chain([USUAL_PATH.to_string()]) {
        if let Some(xml) = read_zip_entry_optional(archive, &path, None, warnings) {
            return Ok((path, xml));
        }
    }
    Err(IdpError::MissingPart(USUAL_PATH.to_string()))
}

fn sheet_descriptors(path: &str, xml: &[u8]) -> IdpResult<Vec<SheetDescriptor>> {
    parse_workbook_sheet_descriptors(xml).map_err(|e| IdpError::Decode {
        context: "xlsx workbook".to_string(),
        message: format!("Failed to parse {path}: {e}"),
    })
}

/// Read and parse a part the workbook can do without. A syntax error keeps
/// what was parsed before it.
fn load_part<T: Default>(
    archive: &mut Package<'_>,
    path: &str,
    parse: impl FnOnce(&[u8], &mut T) -> Result<(), quick_xml::Error>,
    warnings: &mut Vec<Warning>,
) -> T {
    let mut parsed = T::default();
    let Some(xml) = read_zip_entry_optional(archive, path, None, warnings) else {
        return parsed;
    };
    if let Err(error) = parse(&xml, &mut parsed) {
        warnings.push(Warning {
            kind: WarningKind::MalformedContent,
            message: format!("Failed to parse {path}: {error}"),
            page: None,
        });
    }
    parsed
}

#[cfg(test)]
mod tests;
