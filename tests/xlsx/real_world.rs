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

fn texts(result: &DecodeResult) -> Vec<String> {
    cells(result).into_iter().map(|(text, _)| text).collect()
}

fn warned(result: &DecodeResult, text: &str) -> bool {
    result.warnings.iter().any(|w| w.message.contains(text))
}

#[test]
fn an_unreadable_cell_costs_only_itself() {
    let result = decode_sheet(
        r#"<sheetData>
  <row r="3"><c r="C3"><v>10</v></c><c r="D3" t="future"><v>20</v></c></row>
  <row r="4"><c r="?!"><v>99</v></c><c r="C4"><v>30</v></c><c r="D4" t="s"><v>7</v></c></row>
  <row r="5"><c r="A5"><v><![CDATA[40]]></v></c></row>
  <row r="6"><c r="A6"><v>50</v></c><c r="B6"><v>60</v></wrong></c></row>
</sheetData>"#,
        &[],
    );
    assert_eq!(position(&result, "10"), (2, 2));
    assert_eq!(position(&result, "20"), (2, 3));
    assert_eq!(position(&result, "30"), (3, 2));
    assert_eq!(texts(&result), ["10", "20", "30", "40", "50"]);
    for problem in ["'future'", "'?!'", "index '7'", "ill-formed"] {
        assert!(warned(&result, problem), "{problem}: {:?}", result.warnings);
    }
}

#[test]
fn rows_without_a_number_are_counted_even_when_empty() {
    let result = decode_sheet(
        "<sheetData><row><c><v>1</v></c></row><row/><row><c/><c><v>2</v></c></row></sheetData>",
        &[],
    );
    assert_eq!(position(&result, "2"), (2, 1));
}

#[test]
fn escaped_characters_are_decoded() {
    let result = decode_sheet(
        r#"<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>caf_x00E9_ _x005F_x0041_</t></is></c></row></sheetData>"#,
        &[],
    );
    assert_eq!(texts(&result), ["café _x0041_"]);
}

#[test]
fn numbers_show_what_excel_shows() {
    let styles = format!(
        r##"<styleSheet xmlns="{MAIN}"><numFmts count="3">
  <numFmt numFmtId="164" formatCode="#,##0.00\ [$€-40C]"/>
  <numFmt numFmtId="165" formatCode="General&quot; kg&quot;"/>
  <numFmt numFmtId="166" formatCode="@"/>
</numFmts><cellXfs count="5">
  <xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="165"/><xf numFmtId="166"/><xf numFmtId="7"/>
</cellXfs></styleSheet>"##
    );
    let cases = [
        (0, "19.989999999999998", "19.99"),
        (0, "4012888888881881", "4012888888881881"),
        (0, "1.23456789012E+11", "123456789012"),
        (1, "1234.5", "1,234.50 €"),
        (2, "5.0999999999999996", "5.1 kg"),
        (3, "0.10000000000000001", "0.10000000000000001"),
        (4, "-1234.5", "($1,234.50)"),
    ];
    let rows: String = cases
        .iter()
        .map(|(style, value, _)| format!(r#"<row><c s="{style}"><v>{value}</v></c></row>"#))
        .collect();
    let result = decode_sheet(
        &format!("<sheetData>{rows}</sheetData>"),
        &[("xl/styles.xml", &styles)],
    );
    assert_eq!(texts(&result), cases.map(|(_, _, shown)| shown));
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
}

/// Two declared tables, with a title, a side note and a total around them.
fn sheet_with_tables() -> DecodeResult {
    let cell = |reference: &str, text: &str| {
        format!(r#"<c r="{reference}" t="inlineStr"><is><t>{text}</t></is></c>"#)
    };
    let rows = [
        vec![("A1", "Title")],
        vec![("A3", "Name"), ("B3", "Age"), ("D3", "City")],
        vec![("A4", "Ann"), ("B4", "41"), ("D4", "Lyon")],
        vec![("A6", "Total"), ("B6", "1")],
    ];
    let body: String = rows
        .iter()
        .map(|row| {
            let cells: String = row.iter().map(|(r, t)| cell(r, t)).collect();
            format!(r#"<row r="{}">{cells}</row>"#, &row[0].0[1..])
        })
        .collect();
    let rels = format!(
        r#"<Relationships><Relationship Id="t1" Type="{REL}/table" Target="../tables/table1.xml"/><Relationship Id="t2" Type="{REL}/table" Target="../tables/table2.xml"/></Relationships>"#
    );
    decode_sheet(
        &format!(
            r#"<sheetData>{body}</sheetData><tableParts count="2"><tablePart r:id="t1"/><tablePart r:id="t2"/></tableParts>"#
        ),
        &[
            ("xl/worksheets/_rels/sheet1.xml.rels", &rels),
            ("xl/tables/table1.xml", r#"<table ref="A3:B4"/>"#),
            ("xl/tables/table2.xml", r#"<table ref="D3:D4"/>"#),
        ],
    )
}

#[test]
fn declared_tables_and_what_surrounds_them_stay_apart() {
    let result = sheet_with_tables();
    let markdown = olga::output::prim_spatial::render_markdown(&result.primitives);
    let expected = "\
# S

Title

| **Name** | **Age** |
| -------- | ------- |
| Ann      | 41      |

| **City** |
| -------- |
| Lyon     |

| Total | 1   |
| ----- | --- |
";
    assert_eq!(markdown, expected);

    let structure = olga::structure::StructureEngine::new(Default::default()).structure(result);
    let tables: Vec<_> = structure
        .root
        .children
        .iter()
        .flat_map(|section| std::iter::once(section).chain(&section.children))
        .filter(|node| matches!(node.kind, olga::model::NodeKind::Table { .. }))
        .map(|table| {
            table
                .children
                .iter()
                .flat_map(|row| &row.children)
                .filter_map(|cell| cell.text().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        tables,
        [
            vec!["Name", "Age", "Ann", "41"],
            vec!["City", "Lyon"],
            vec!["Total", "1"],
        ]
    );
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
