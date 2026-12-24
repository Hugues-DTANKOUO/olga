//! Reads the cells of a worksheet part.

use std::borrow::Cow;
use std::collections::BTreeMap;

use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader as XmlReader;

use crate::error::{Warning, WarningKind};
use crate::formats::xml_utils::{attr_value, local_name, resolve_general_ref};

use super::super::number_format::{
    CellNumberFormat, FormatOptions, format_unstyled_number, format_value, is_general_code,
    push_format_warnings_into,
};
use super::super::rich_text::{RichText, unescape_xstring};
use super::WorkbookContext;
use super::metadata::{MAX_ROWS, parse_cell_ref};

/// One cell with something to show.
#[derive(Debug)]
pub(super) struct SheetCell<'a> {
    pub(super) row: u32,
    pub(super) col: u32,
    pub(super) content: Cow<'a, str>,
    /// Stored as text, as opposed to a number, a date, a boolean or an error.
    pub(super) is_text: bool,
}

/// Read every non-empty cell, in document order.
///
/// Whatever cannot be read costs only itself: a cell that makes no sense is
/// skipped, and an XML error keeps the cells before it. Both leave a warning.
pub(super) fn read_sheet_cells<'a>(
    xml: &str,
    sheet_name: &str,
    page: u32,
    workbook: &'a WorkbookContext,
    text_budget: &mut usize,
    warnings: &mut Vec<Warning>,
) -> Vec<SheetCell<'a>> {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);
    reader.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    let mut cells = Vec::new();
    let mut problems = CellProblems::default();
    let (mut row, mut col) = (0u32, 0u32);

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) if local_name(e.name()) == "row" => {
                row = row_index(e).unwrap_or(row);
                col = 0;
            }
            Ok(Event::End(ref e)) if local_name(e.name()) == "row" => row += 1,
            Ok(Event::Start(ref e)) if local_name(e.name()) == "c" => {
                let attributes = CellAttributes::parse(e);
                let value = match CellValue::read(&mut reader) {
                    Ok(value) => value,
                    Err(error) => {
                        problems.add(WarningKind::MalformedContent, "xml", || error);
                        break;
                    }
                };
                match &attributes.reference {
                    None => {}
                    Some(reference) => match parse_cell_ref(reference) {
                        Some(position) => (row, col) = position,
                        None => {
                            problems.add(WarningKind::MalformedContent, "ref", || {
                                format!("Malformed cell reference '{reference}'; skipped cell")
                            });
                            continue;
                        }
                    },
                }
                let content = value.render(&attributes, page, workbook, &mut problems, warnings);
                if !content.is_empty() {
                    let Some(remaining) = text_budget.checked_sub(content.len()) else {
                        problems.add(WarningKind::TruncatedContent, "budget", || {
                            "The workbook expands past the text limit; skipped the rest".into()
                        });
                        break;
                    };
                    *text_budget = remaining;
                    cells.push(SheetCell {
                        row,
                        col,
                        content,
                        is_text: matches!(
                            attributes.cell_type.as_deref(),
                            Some("s" | "str" | "inlineStr")
                        ),
                    });
                }
                col += 1;
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                problems.add(WarningKind::MalformedContent, "xml", || error.to_string());
                break;
            }
            _ => {}
        }
    }

    problems.report(sheet_name, page, warnings);
    cells
}

fn row_index(row: &BytesStart<'_>) -> Option<u32> {
    row.attributes()
        .flatten()
        .find(|attr| local_name(attr.key) == "r")
        .and_then(|attr| attr_value(&attr).parse::<u32>().ok())
        .filter(|row| (1..=MAX_ROWS).contains(row))
        .map(|row| row - 1)
}

#[derive(Default)]
struct CellAttributes {
    reference: Option<String>,
    cell_type: Option<String>,
    style: Option<u32>,
}

impl CellAttributes {
    fn parse(cell: &BytesStart<'_>) -> Self {
        let mut parsed = Self::default();
        for attr in cell.attributes().flatten() {
            match local_name(attr.key) {
                "r" => parsed.reference = Some(attr_value(&attr)),
                "t" => parsed.cell_type = Some(attr_value(&attr)),
                "s" => parsed.style = attr_value(&attr).parse().ok(),
                _ => {}
            }
        }
        parsed
    }
}

/// Raw content of a `<c>` element.
#[derive(Default)]
struct CellValue {
    has_formula: bool,
    /// Text of `<v>`, when present.
    value: Option<String>,
    /// Text of `<is>`.
    inline: String,
}

impl CellValue {
    fn read(reader: &mut XmlReader<&[u8]>) -> Result<Self, String> {
        let mut cell = Self::default();
        let mut inline = RichText::default();
        let mut in_value = false;
        let mut buf = Vec::new();

        loop {
            buf.clear();
            let event = reader
                .read_event_into(&mut buf)
                .map_err(|error| error.to_string())?;
            match event {
                Event::Start(ref e) => match local_name(e.name()) {
                    "f" => cell.has_formula = true,
                    "v" => {
                        in_value = true;
                        cell.value.get_or_insert_default();
                    }
                    name => inline.start(name),
                },
                Event::End(ref e) => match local_name(e.name()) {
                    "c" => break,
                    "v" => in_value = false,
                    name => inline.end(name),
                },
                Event::Text(ref e) => match &mut cell.value {
                    Some(value) if in_value => value.push_str(e),
                    _ => inline.text(e),
                },
                Event::CData(ref e) => match &mut cell.value {
                    Some(value) if in_value => value.push_str(e),
                    _ => inline.text(e),
                },
                Event::GeneralRef(ref e) => match &mut cell.value {
                    Some(value) if in_value => value.extend(resolve_general_ref(e)),
                    _ => inline.reference(e),
                },
                Event::Eof => return Err("The sheet ends inside a cell".to_string()),
                _ => {}
            }
        }
        cell.inline = inline.take();
        Ok(cell)
    }

    /// The text Excel would show for this cell.
    fn render<'a>(
        self,
        attributes: &CellAttributes,
        page: u32,
        workbook: &'a WorkbookContext,
        problems: &mut CellProblems,
        warnings: &mut Vec<Warning>,
    ) -> Cow<'a, str> {
        if self.has_formula && self.value.is_none() && self.inline.is_empty() {
            problems.add(WarningKind::PartialExtraction, "formula", || {
                "Formula cell had no cached value; skipped cell content".to_string()
            });
            return Cow::default();
        }
        let value = self.value.unwrap_or_default();

        Cow::Owned(match attributes.cell_type.as_deref() {
            Some("s") => {
                let string = value
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| workbook.shared_strings.get(index));
                return match string {
                    Some(string) => Cow::Borrowed(string),
                    None => {
                        problems.add(WarningKind::PartialExtraction, "string", || {
                            format!("Shared string index '{value}' does not exist")
                        });
                        Cow::default()
                    }
                };
            }
            Some("inlineStr") => self.inline,
            Some("str") => unescape_xstring(value),
            Some("d") => value,
            None | Some("n") => numeric_text(value, attributes.style, page, workbook, warnings),
            Some("b") => matches!(value.trim(), "1" | "true").to_string(),
            Some("e") if value.is_empty() => value,
            Some("e") => format!("#ERR:{value}"),
            Some(unknown) => {
                problems.add(WarningKind::UnsupportedElement, "type", || {
                    format!("Unknown cell type '{unknown}'; kept its raw value")
                });
                if value.is_empty() { self.inline } else { value }
            }
        })
    }
}

/// Display a stored number through the cell's number format.
///
/// Cells without a format, and cells formatted as text (`@`), keep the
/// digits as stored.
fn numeric_text(
    value: String,
    style: Option<u32>,
    page: u32,
    workbook: &WorkbookContext,
    warnings: &mut Vec<Warning>,
) -> String {
    let styles = &workbook.styles;
    if styles.format_for_style(style) == CellNumberFormat::Text {
        return value;
    }
    let Some(code) = styles
        .format_code_for_style(style)
        .filter(|code| !is_general_code(code))
    else {
        return format_unstyled_number(&value);
    };
    let number = value.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    let Some(number) = number else {
        if !value.trim().is_empty() {
            warnings.push(Warning {
                kind: WarningKind::MalformedContent,
                message: format!("Styled numeric cell carried non-numeric value '{value}'"),
                page: Some(page),
            });
        }
        return value;
    };
    let options = FormatOptions {
        date_1904: workbook.date_1904,
    };
    let formatted = format_value(number, code, &options);
    push_format_warnings_into(&formatted, Some(page), warnings);
    formatted.text
}

/// Problems met while reading cells, one warning per kind of problem.
///
/// The same defect usually repeats on thousands of cells.
#[derive(Default)]
struct CellProblems(BTreeMap<&'static str, (WarningKind, String, usize)>);

impl CellProblems {
    fn add(&mut self, kind: WarningKind, key: &'static str, message: impl FnOnce() -> String) {
        self.0.entry(key).or_insert_with(|| (kind, message(), 0)).2 += 1;
    }

    fn report(self, sheet_name: &str, page: u32, warnings: &mut Vec<Warning>) {
        for (kind, message, count) in self.0.into_values() {
            let times = if count > 1 {
                format!(" ({count} cells)")
            } else {
                String::new()
            };
            warnings.push(Warning {
                kind,
                message: format!("Sheet '{sheet_name}': {message}{times}"),
                page: Some(page),
            });
        }
    }
}
