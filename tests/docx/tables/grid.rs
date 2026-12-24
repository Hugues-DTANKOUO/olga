use super::*;
use olga::api::{Document, Format};

fn cell(properties: &str, text: &str) -> String {
    format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
}

fn row(properties: &str, cells: &[String]) -> String {
    format!(
        "<w:tr><w:trPr>{properties}</w:trPr>{}</w:tr>",
        cells.concat()
    )
}

fn table(rows: &[String]) -> String {
    format!("<w:tbl>{}</w:tbl>", rows.concat())
}

fn plain(text: &str) -> String {
    cell("", text)
}

/// Text, table, whether a header, row, column, row span and column span.
type Placed = (String, u32, bool, u32, u32, u32, u32);

fn placed(body: &str) -> Vec<Placed> {
    let result = DocxDecoder::new().decode(build_docx(body)).unwrap();
    result
        .primitives
        .iter()
        .map(|primitive| {
            let text = primitive.text_content().unwrap().to_string();
            let table = primitive.table_id().unwrap();
            primitive
                .hints
                .iter()
                .find_map(|hint| match hint.kind {
                    HintKind::TableCell {
                        row,
                        col,
                        rowspan,
                        colspan,
                    } => Some((text.clone(), table, false, row, col, rowspan, colspan)),
                    HintKind::TableHeader {
                        row,
                        col,
                        rowspan,
                        colspan,
                    } => Some((text.clone(), table, true, row, col, rowspan, colspan)),
                    _ => None,
                })
                .unwrap()
        })
        .collect()
}

fn at(
    text: &str,
    table: u32,
    is_header: bool,
    row: u32,
    col: u32,
    rowspan: u32,
    colspan: u32,
) -> Placed {
    (
        text.to_string(),
        table,
        is_header,
        row,
        col,
        rowspan,
        colspan,
    )
}

#[test]
fn header_rows_keep_their_row() {
    let header = "<w:tblHeader/>";
    let body = table(&[
        row(header, &[plain("a")]),
        row(header, &[plain("b")]),
        row("", &[plain("c")]),
    ]);
    assert_eq!(
        placed(&body),
        [
            at("a", 0, true, 0, 0, 1, 1),
            at("b", 0, true, 1, 0, 1, 1),
            at("c", 0, false, 2, 0, 1, 1),
        ]
    );
}

#[test]
fn tables_that_follow_each_other_or_nest_have_their_own_grid() {
    let inner = table(&[row("", &[plain("i1"), plain("i2")])]);
    let outer = format!(
        "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>pre</w:t></w:r></w:p>{inner}<w:p><w:r><w:t>post</w:t></w:r></w:p></w:tc>{}</w:tr></w:tbl>",
        plain("o2")
    );
    let body = outer + "<w:p/>" + &table(&[row("", &[plain("n")])]);
    let docx = build_docx(&body);
    assert_eq!(
        placed(&body),
        [
            at("pre", 0, false, 0, 0, 1, 1),
            at("i1", 1, false, 0, 0, 1, 1),
            at("i2", 1, false, 0, 1, 1, 1),
            at("post", 0, false, 0, 0, 1, 1),
            at("o2", 0, false, 0, 1, 1, 1),
            at("n", 2, false, 0, 0, 1, 1),
        ]
    );
    let markdown = Document::open_bytes(docx, Some(Format::Docx))
        .unwrap()
        .markdown()
        .to_string();
    for text in ["pre", "i1", "i2", "post", "o2", "n"] {
        assert!(markdown.contains(text), "{text} is missing from {markdown}");
    }
}

#[test]
fn table_ids_are_unique_across_parts() {
    let header = format!(
        "<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{}</w:hdr>",
        table(&[row("", &[plain("h")])])
    );
    let result = DocxDecoder::new()
        .decode(build_docx_with_parts_and_rels(
            &table(&[row("", &[plain("b")])]),
            None,
            None,
            &[r#"<Relationship Id="h" Type="t/header" Target="header1.xml"/>"#],
            &[("word/header1.xml", header.as_bytes())],
        ))
        .unwrap();
    let ids: Vec<Option<u32>> = result.primitives.iter().map(Primitive::table_id).collect();
    assert_eq!(ids, [Some(0), Some(1)]);
}

#[test]
fn cells_after_skipped_columns_stay_under_their_header() {
    let body = table(&[row("<w:gridBefore w:val=\"2\"/>", &[plain("c")])]);
    assert_eq!(placed(&body), [at("c", 0, false, 0, 2, 1, 1)]);
}

#[test]
fn a_vertical_merge_ends_at_the_first_row_that_leaves_it() {
    let restart = "<w:vMerge w:val=\"restart\"/>";
    let body = table(&[
        row("", &[cell(restart, "a")]),
        row("", &[cell("<w:vMerge/>", "a2")]),
        row("", &[plain("b")]),
        row("", &[cell("<w:vMerge/>", "c")]),
    ]);
    assert_eq!(
        placed(&body),
        [
            at("a", 0, false, 0, 0, 2, 1),
            at("a2", 0, false, 0, 0, 2, 1),
            at("b", 0, false, 2, 0, 1, 1),
            at("c", 0, false, 3, 0, 1, 1),
        ]
    );
}

#[test]
fn a_span_cannot_claim_more_columns_than_the_table_has() {
    let span = |columns: u32| format!("<w:gridSpan w:val=\"{columns}\"/>");
    let cells = row(
        "",
        &[
            cell(&span(u32::MAX), "a"),
            cell(&(span(4_000_000) + "<w:vMerge w:val=\"restart\"/>"), "b"),
        ],
    );
    assert_eq!(
        placed(&table(&[cells])),
        [
            at("a", 0, false, 0, 0, 1, 63),
            at("b", 0, false, 0, 63, 1, 63)
        ]
    );
    // A grid that declares more columns than Word allows is believed.
    let wide = format!(
        "<w:tbl><w:tblGrid>{}</w:tblGrid>{}</w:tbl>",
        "<w:gridCol/>".repeat(100),
        row("", &[cell(&span(100), "w")])
    );
    assert_eq!(placed(&wide), [at("w", 0, false, 0, 0, 1, 100)]);
}

#[test]
fn nesting_depth_does_not_multiply_the_hints() {
    const DEPTH: usize = 3_000;
    let open = "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p>";
    let body = open.repeat(DEPTH) + &"</w:tc></w:tr></w:tbl>".repeat(DEPTH);
    let result = DocxDecoder::new().decode(build_docx(&body)).unwrap();
    assert_eq!(result.primitives.len(), DEPTH);
    assert!(result.primitives.iter().all(|p| p.hints.len() <= 40));
}
