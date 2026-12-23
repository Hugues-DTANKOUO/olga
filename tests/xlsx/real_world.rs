//! Shapes real spreadsheet applications write that a minimal fixture does not.

use std::io::{Cursor, Write};

use olga::model::{HintKind, PrimitiveKind};
use olga::traits::DecodeResult;

use crate::support::xlsx::decode_xlsx;

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Decode a one-sheet workbook made of `sheet_body` plus extra parts.
fn decode_sheet(sheet_body: &str, extra_parts: &[(&str, &str)]) -> DecodeResult {
    let workbook = format!(
        r#"<workbook xmlns="{MAIN}" xmlns:r="{REL}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let workbook_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
    );
    let sheet = format!(r#"<worksheet xmlns="{MAIN}" xmlns:r="{REL}">{sheet_body}</worksheet>"#);
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let parts = [
        ("xl/workbook.xml", workbook.as_str()),
        ("xl/_rels/workbook.xml.rels", workbook_rels.as_str()),
        ("xl/worksheets/sheet1.xml", sheet.as_str()),
    ];
    for (path, content) in parts.iter().chain(extra_parts) {
        zip.start_file(*path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    decode_xlsx(&zip.finish().unwrap().into_inner())
}

/// `(text, hint)` of every cell, without the sheet title.
fn cells(result: &DecodeResult) -> Vec<(String, HintKind)> {
    result
        .primitives
        .iter()
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Text { content, .. } => {
                Some((content.clone(), p.hints.first()?.kind.clone()))
            }
            _ => None,
        })
        .filter(|(_, hint)| !matches!(hint, HintKind::Heading { .. }))
        .collect()
}

fn position(result: &DecodeResult, text: &str) -> (u32, u32) {
    cells(result)
        .into_iter()
        .find_map(|(content, hint)| match hint {
            HintKind::TableCell { row, col, .. } if content.starts_with(text) => Some((row, col)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no cell {text:?} in {:?}", cells(result)))
}

#[test]
fn a_merged_header_is_still_a_header() {
    // Excel writes a self-closing `<c>` for every cell the merge covers.
    let result = decode_sheet(
        r#"<sheetData>
  <row r="1"><c r="A1" s="1" t="inlineStr"><is><t>Identité</t></is></c><c r="B1" s="1"/><c r="C1" t="inlineStr"><is><t>Montant</t></is></c></row>
  <row r="2"><c r="A2" t="inlineStr"><is><t>Doe</t></is></c><c r="B2" t="inlineStr"><is><t>Jane</t></is></c><c r="C2"><v>5000</v></c></row>
</sheetData><mergeCells count="1"><mergeCell ref="A1:B1"/></mergeCells>"#,
        &[],
    );
    let headers: Vec<_> = cells(&result)
        .into_iter()
        .filter_map(|(text, hint)| match hint {
            HintKind::TableHeader { col, colspan, .. } => Some((text, col, colspan)),
            _ => None,
        })
        .collect();
    assert_eq!(
        headers,
        [
            ("Identité".to_string(), 0, 2),
            ("Montant".to_string(), 2, 1)
        ]
    );
}

#[test]
fn inline_strings_skip_layout_whitespace_and_phonetic_guides() {
    let result = decode_sheet(
        r#"<sheetData><row r="1"><c r="A1" t="inlineStr">
  <is>
    <t>東京</t>
    <rPh sb="0" eb="2"><t>トウキョウ</t></rPh>
  </is>
</c></row></sheetData>"#,
        &[],
    );
    assert_eq!(cells(&result)[0].0, "東京");
}

#[test]
fn the_fallback_decoder_keeps_absolute_positions() {
    // An unknown cell type sends the sheet through the workbook decoder,
    // whose range starts at the first used cell.
    let result = decode_sheet(
        r#"<sheetData>
  <row r="3"><c r="C3"><v>10</v></c><c r="D3"><v>20</v></c></row>
  <row r="4"><c r="C4"><v>30</v></c></row>
  <row r="9"><c r="A9" t="future"/></row>
</sheetData><mergeCells count="1"><mergeCell ref="C4:D5"/></mergeCells>"#,
        &[],
    );
    assert_eq!(position(&result, "10"), (2, 2));
    assert_eq!(position(&result, "20"), (2, 3));
    assert_eq!(position(&result, "30"), (3, 2));
}

#[test]
fn a_reference_outside_the_sheet_limits_declares_no_grid() {
    // Honouring these would ask for a grid of four billion rows.
    let result = decode_sheet(
        r#"<sheetData><row r="4294967295"><c r="A1"><v>1</v></c></row></sheetData>
<mergeCells count="2"><mergeCell ref="C5:A2"/><mergeCell ref="A1:ZZZZZZZ4294967295"/></mergeCells>"#,
        &[],
    );
    assert_eq!(position(&result, "1"), (0, 0));
}

#[test]
fn utf16_parts_are_decoded() {
    let sheet = "<worksheet><sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>Été</t></is></c></row></sheetData></worksheet>";
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(sheet.encode_utf16().flat_map(u16::to_le_bytes));
    let workbook = format!(
        r#"<workbook xmlns="{MAIN}" xmlns:r="{REL}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = format!(
        r#"<Relationships><Relationship Id="rId1" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
    );
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in [
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", utf16.as_slice()),
    ] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(content).unwrap();
    }
    let result = decode_xlsx(&zip.finish().unwrap().into_inner());
    assert_eq!(cells(&result)[0].0, "Été");
}
