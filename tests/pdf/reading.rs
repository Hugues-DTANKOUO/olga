//! What the text, markdown and JSON of a page say.

use olga::api::Document;
use olga::output::{markdown, spatial};
use serde_json::Value;

use crate::support::pdf::{Pdf, text_at};

fn text(pdf: &[u8]) -> Vec<String> {
    let pages = spatial::render_from_bytes(pdf, &Default::default()).expect("renders");
    pages.into_iter().flat_map(|page| page.lines).collect()
}

fn page(content: &str) -> Vec<u8> {
    Pdf::new().page("", content).build()
}

/// `(type, text)` of every element that has text, nested ones included.
fn json_texts(pdf: Vec<u8>) -> Vec<(String, String)> {
    fn collect(value: &Value, out: &mut Vec<(String, String)>) {
        match value {
            Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
            Value::Object(fields) => {
                if let (Some(kind), Some(text)) = (fields.get("type"), fields.get("text"))
                    && let (Some(kind), Some(text)) = (kind.as_str(), text.as_str())
                {
                    out.push((kind.to_string(), text.to_string()));
                }
                fields.values().for_each(|field| collect(field, out));
            }
            _ => {}
        }
    }
    let doc = Document::open_bytes(pdf, None).expect("opens");
    let mut out = Vec::new();
    collect(&doc.to_json().expect("structures")["elements"], &mut out);
    out
}

fn contains(texts: &[(String, String)], wanted: &str) -> bool {
    texts.iter().any(|(_, text)| text.contains(wanted))
}

#[test]
fn a_page_number_is_kept_as_a_footer() {
    let content = text_at(72.0, 700.0, "Body text") + &text_at(300.0, 30.0, "12");
    let texts = json_texts(page(&content));
    assert!(
        texts.contains(&("page_footer".into(), "12".into())),
        "{texts:?}"
    );
}

#[test]
fn a_number_at_the_end_of_a_bottom_line_is_not_a_page_number() {
    let content = text_at(72.0, 700.0, "Body text")
        + &text_at(72.0, 60.0, "Number of items")
        + &text_at(400.0, 60.0, "42");
    let texts = json_texts(page(&content));
    assert!(contains(&texts, "42"), "{texts:?}");
    assert!(
        texts.iter().all(|(kind, _)| kind != "page_footer"),
        "{texts:?}"
    );
}

/// A page as tall as fifteen letters, with one line every 14 points.
#[test]
fn a_very_tall_page_keeps_one_row_per_line() {
    const LINES: usize = 850;
    let content: String = (0..LINES)
        .map(|line| text_at(72.0, 11_950.0 - 14.0 * line as f32, &format!("Line {line}")))
        .collect();
    let lines = text(
        &Pdf::new()
            .page("/MediaBox [0 0 612 12000]", &content)
            .build(),
    );
    let expected: Vec<String> = (0..LINES).map(|line| format!("Line {line}")).collect();
    assert_eq!(lines, expected);
}

#[test]
fn a_rule_far_off_the_page_does_not_squeeze_the_text() {
    let words = text_at(72.0, 700.0, "First line") + &text_at(72.0, 680.0, "Second line");
    let ruled = format!("{words} 72 690 m 90000 690 l S 72 -90000 m 72 90000 l S");
    let lines = text(&page(&ruled)).join("\n");
    assert!(lines.contains("First line"), "{lines}");
    assert!(lines.contains("Second line"), "{lines}");
    assert!(lines.lines().count() < 100, "{lines}");
}

#[test]
fn superscripts_and_subscripts_stay_in_their_word() {
    let moved = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (Area 10 m) Tj \
                 /F1 7 Tf 1 0 0 1 127.4 705 Tm (2) Tj /F1 12 Tf 1 0 0 1 131.2 700 Tm ( of H) Tj \
                 /F1 7 Tf 1 0 0 1 156.6 698 Tm (2) Tj /F1 12 Tf 1 0 0 1 160.5 700 Tm (O) Tj ET";
    // pdf_oxide does not tell that these are raised.
    let raised = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (Area 10 m) Tj 5 Ts /F1 7 Tf (2) Tj \
                  0 Ts /F1 12 Tf ( of H) Tj -2 Ts /F1 7 Tf (2) Tj 0 Ts /F1 12 Tf (O) Tj ET";
    for (content, expected) in [(moved, "Area 10 m² of H₂O"), (raised, "Area 10 m2 of H2O")] {
        assert_eq!(text(&page(content)), [expected]);
        let texts = json_texts(page(content));
        assert_eq!(texts, [("paragraph".to_string(), expected.to_string())]);
    }
}

#[test]
fn letter_spacing_does_not_cut_words() {
    let content = "BT /F1 12 Tf 6 Tc 1 0 0 1 72 700 Tm (NORDWIND LTD) Tj ET";
    let expected = "NORDWIND LTD";
    assert_eq!(text(&page(content)), [expected]);
    assert!(contains(&json_texts(page(content)), expected));
}

/// A large title above small print, next to a column whose baselines fall in
/// between.
#[test]
fn lines_are_not_chained_together_by_another_column() {
    let content = "BT /F1 16 Tf 1 0 0 1 72 700 Tm (NORDWIND) Tj /F1 7 Tf 1 0 0 1 72 690 Tm \
                   (SUPPLY AND LOGISTICS) Tj /F1 14 Tf 1 0 0 1 400 696 Tm (INVOICE) Tj \
                   /F1 14 Tf 1 0 0 1 480 693 Tm (No 7) Tj ET";
    let texts = json_texts(page(content));
    for wanted in ["NORDWIND", "SUPPLY AND LOGISTICS"] {
        assert!(contains(&texts, wanted), "{texts:?}");
    }
}

/// The letters of שלום עולם placed from left to right as they are seen.
#[test]
fn hebrew_reads_from_the_right() {
    let to_unicode = "/CIDInit /ProcSet findresource begin begincmap \
        1 begincodespacerange <00> <FF> endcodespacerange \
        6 beginbfchar <61> <05E9> <62> <05DC> <63> <05D5> <64> <05DD> <65> <05E2> <20> <0020> \
        endbfchar endcmap end";
    let pdf = Pdf::new().stream("", to_unicode);
    let cmap = pdf.next() - 1;
    let font = pdf.next();
    let pdf = pdf
        .object(format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode {cmap} 0 R >>"
        ))
        .page(
            &format!("/Resources << /Font << /F1 {font} 0 R >> >>"),
            &text_at(72.0, 700.0, "dbce dcba"),
        )
        .build();
    let expected = "שלום עולם";
    assert_eq!(text(&pdf), [expected]);
    assert!(contains(&json_texts(pdf), expected));
}

#[test]
fn filled_fields_and_free_text_are_read() {
    let pdf = Pdf::new();
    let first = pdf.next();
    let pdf = pdf
        .object(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Awa Diop) \
             /Rect [200 640 400 660] >>",
        )
        .object(
            "<< /Type /Annot /Subtype /FreeText /Contents (Checked) /Rect [200 600 400 620] >>",
        )
        .object("<< /Type /Annot /Subtype /Widget /FT /Tx /T (x) /V (Unseen) /F 2 /Rect [200 560 400 580] >>")
        .stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 10] /Resources << /Font << /F1 3 0 R >> >>",
            "BT /F1 6 Tf 2 2 Td (Drawn value) Tj ET",
        );
    let form = pdf.next() - 1;
    let pdf = pdf.object(format!(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (y) /V (Other) /Rect [200 520 400 540] \
         /AP << /N {form} 0 R >> >>"
    ));
    let last = pdf.next() - 1;
    let fields = [first, first + 1, first + 2, last].map(|id| format!("{id} 0 R"));
    let pdf = pdf
        .page(
            &format!("/Annots [{}]", fields.join(" ")),
            &text_at(72.0, 645.0, "Name"),
        )
        .build();

    let lines = text(&pdf);
    let name = lines.iter().find(|line| line.starts_with("Name"));
    assert!(
        name.is_some_and(|line| line.ends_with("Awa Diop")),
        "{lines:?}"
    );
    let texts = json_texts(pdf);
    for wanted in ["Awa Diop", "Checked", "Drawn value"] {
        assert!(lines.iter().any(|line| line.contains(wanted)), "{lines:?}");
        assert!(contains(&texts, wanted), "{wanted}: {texts:?}");
    }
    for hidden in ["Unseen", "Other"] {
        assert!(!contains(&texts, hidden), "{hidden}: {texts:?}");
    }
}

/// The corners of the rectangle are given in reverse and the action is an
/// object of its own.
#[test]
fn a_link_is_found_however_it_is_written() {
    let pdf = Pdf::new();
    let action = pdf.next();
    let pdf = pdf
        .object("<< /S /URI /URI (https://example.org/) >>")
        .page(
            &format!(
                "/Annots [<< /Type /Annot /Subtype /Link /Rect [110 712 70 698] /A {action} 0 R >>]"
            ),
            &text_at(72.0, 700.0, "Here"),
        )
        .build();
    assert_eq!(text(&pdf), ["Here  <https://example.org/>"]);
    let pages = markdown::render_from_bytes(&pdf, &Default::default()).expect("renders");
    assert_eq!(pages[0].lines, ["[Here](https://example.org/)"]);
}

#[test]
fn a_turned_page_reads_like_an_upright_one() {
    let content = |matrix: &str| {
        format!(
            "q {matrix} cm BT /F1 12 Tf 1 0 0 1 72 700 Tm (First line) Tj 0 -20 Td (Second line) Tj ET Q"
        )
    };
    let upright = text(&page(&content("1 0 0 1 0 0")));
    assert_eq!(upright, ["First line", "Second line"]);
    for (entries, matrix) in [
        ("/MediaBox [0 0 792 612] /Rotate 90", "0 1 -1 0 792 0"),
        ("/Rotate 180", "-1 0 0 -1 612 792"),
        ("/MediaBox [0 0 792 612] /Rotate 270", "0 -1 1 0 0 612"),
    ] {
        let turned = text(&Pdf::new().page(entries, &content(matrix)).build());
        assert_eq!(turned, upright, "{entries}");
    }
}

#[test]
fn text_printed_sideways_comes_after_the_page() {
    let content = text_at(72.0, 700.0, "Body of the page")
        + "BT /F1 9 Tf 0 1 -1 0 30 300 Tm (Side note) Tj ET";
    assert_eq!(text(&page(&content)), ["Body of the page", "Side note"]);
}

/// A tagged page: one text per line, `(x, y, text)`, numbered in order, and
/// the structure that refers to them.
fn tagged(texts: &[(f32, f32, &str)], structure: &str) -> Vec<u8> {
    let content: String = texts
        .iter()
        .enumerate()
        .map(|(mcid, (x, y, text))| {
            format!("/P << /MCID {mcid} >> BDC {}EMC\n", text_at(*x, *y, text))
        })
        .collect();
    let pdf = Pdf::new().page("/StructParents 0", &content);
    let root = pdf.next();
    let structure = structure.replace("<<", &format!("<< /Pg {} 0 R", root - 1));
    pdf.catalog(&format!(
        "/MarkInfo << /Marked true >> /StructTreeRoot {root} 0 R"
    ))
    .object(format!("<< /Type /StructTreeRoot /K [{structure}] >>"))
    .build()
}

/// Titles, paragraphs and sections, each section in brackets.
fn outline(pdf: Vec<u8>) -> String {
    fn walk(value: &Value, out: &mut String) {
        for item in value.as_array().into_iter().flatten() {
            let is_section = item["type"] == "section";
            out.push_str(if is_section { "[ " } else { "" });
            if let Some(text) = item["text"].as_str() {
                out.push_str(text);
                out.push(' ');
            }
            walk(&item["children"], out);
            out.push_str(if is_section { "] " } else { "" });
        }
    }
    let doc = Document::open_bytes(pdf, None).expect("opens");
    let mut out = String::new();
    walk(&doc.to_json().expect("structures")["elements"], &mut out);
    out.trim_end().to_string()
}

#[test]
fn the_text_that_opens_or_closes_a_section_is_kept() {
    let pdf = tagged(
        &[
            (72.0, 700.0, "Alone in its section."),
            (72.0, 650.0, "First of two."),
            (72.0, 600.0, "Second of two."),
            (72.0, 550.0, "After the sections."),
        ],
        "<< /S /Sect /K [<< /S /P /K 0 >>] >>
         << /S /Sect /K [<< /S /Figure >>] >>
         << /S /Sect /K [<< /S /Div /K [<< /S /P /K 1 >>] >> << /S /P /K 2 >>] >>
         << /S /P /K 3 >>",
    );
    assert_eq!(
        outline(pdf),
        "[ Alone in its section. ] [ [ First of two. ] Second of two. ] After the sections."
    );
}

#[test]
fn sections_side_by_side_do_not_swallow_what_follows() {
    let pdf = tagged(
        &[
            (72.0, 700.0, "Left"),
            (320.0, 700.0, "Right"),
            (72.0, 600.0, "Below them."),
        ],
        "<< /S /Sect /K [<< /S /P /K 0 >>] >>
         << /S /Sect /K [<< /S /P /K 1 >>] >>
         << /S /P /K 2 >>",
    );
    let outline = outline(pdf);
    assert!(outline.ends_with("] Below them."), "{outline}");
    assert!(outline.contains("Left"), "{outline}");
    assert!(outline.contains("Right"), "{outline}");
}

#[test]
fn a_division_in_a_cell_stays_in_the_table() {
    let cell = |mcid| format!("<< /S /TD /K [<< /S /Div /K [<< /S /P /K {mcid} >>] >>] >>");
    let row = |a, b| format!("<< /S /TR /K [{} {}] >>", cell(a), cell(b));
    let pdf = tagged(
        &[
            (72.0, 700.0, "a1"),
            (320.0, 700.0, "b1"),
            (72.0, 680.0, "a2"),
            (320.0, 680.0, "b2"),
        ],
        &format!("<< /S /Table /K [{} {}] >>", row(0, 1), row(2, 3)),
    );
    let doc = Document::open_bytes(pdf, None).expect("opens");
    let tables = doc.tables();
    assert_eq!(tables.len(), 1);
    let json = doc.to_json().expect("structures")["elements"].to_string();
    for text in ["a1", "b1", "a2", "b2"] {
        assert!(json.contains(text), "{json}");
    }
}
