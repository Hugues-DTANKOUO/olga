//! Small files built to cost much more than their size.

use olga::api::{Document, Error};
use olga::formats::pdf::PdfDecoder;
use olga::model::{Primitive, PrimitiveKind};
use olga::output::spatial;
use olga::traits::{DecodeResult, FormatDecoder};

use crate::support::pdf::{Pdf, text_at};

fn decode(pdf: Vec<u8>) -> DecodeResult {
    PdfDecoder.decode(pdf).expect("the PDF opens")
}

fn has_warning(result: &DecodeResult, part: &str) -> bool {
    result.warnings.iter().any(|w| w.message.contains(part))
}

/// The page tree's second child is an inner node that lists its own parent.
#[test]
fn a_cyclic_page_tree_ends() {
    let pdf = Pdf::new().page("", &text_at(72.0, 700.0, "First page"));
    let node = pdf.next();
    let pdf = pdf
        .object("<< /Type /Pages /Parent 2 0 R /Kids [2 0 R] /Count 1 >>")
        .kid(node)
        .build();

    let text = Document::open_bytes(pdf, None).expect("opens").text();
    assert!(text.contains("First page"), "{text}");
}

/// Each level invokes the next one twice, so 24 levels ask for 16 million
/// invocations out of a few kilobytes.
#[test]
fn nested_forms_run_out_of_budget_instead_of_time() {
    const LEVELS: usize = 24;
    let mut pdf = Pdf::new();
    let first = pdf.next();
    for level in 0..LEVELS {
        let next = first + level + 1;
        let (resources, content) = if level + 1 < LEVELS {
            (
                format!("/Resources << /XObject << /X {next} 0 R >> >>"),
                "/X Do /X Do",
            )
        } else {
            (String::new(), "0 0 10 10 re S")
        };
        pdf = pdf.stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 612 792] {resources}"),
            content,
        );
    }
    let resources = format!("/Resources << /Font << /F1 3 0 R >> /XObject << /X {first} 0 R >> >>");
    let content = format!("{}/X Do", text_at(72.0, 700.0, "Still read"));
    let result = decode(pdf.page(&resources, &content).build());

    assert!(has_warning(&result, "nest too deeply or repeat too often"));
    assert!(result.primitives.iter().any(|p| matches!(
        &p.kind,
        PrimitiveKind::Text { content, .. } if content == "Still read"
    )));
}

/// Lowercasing `İ` makes the haystack longer than the text it came from.
#[test]
fn search_survives_letters_that_change_length_when_lowercased() {
    let html = "<p>İİİİ straße needle</p>".as_bytes().to_vec();
    let doc = Document::open_bytes(html, Some(olga::api::Format::Html)).expect("opens");
    let hits = doc.search("NEEDLE");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].match_text, "needle");
}

/// A damaged byte in the header of the page object, which pdf_oxide cuts in
/// the middle of a character.
#[test]
fn a_panic_in_the_parser_is_an_error() {
    let mut pdf = Pdf::new().page("", &text_at(72.0, 700.0, "Here")).build();
    for id in b"345" {
        let header = [b'\n', *id, b' ', b'0', b' ', b'o', b'b', b'j'];
        if let Some(at) = pdf.windows(8).position(|w| w == header) {
            pdf[at + 2] = 0xB8;
        }
    }
    let decoded = PdfDecoder.decode(pdf.clone()).map(|_| ());
    let rendered = spatial::render_from_bytes(&pdf, &Default::default()).map(|_| ());
    for result in [decoded, rendered] {
        assert!(matches!(result, Err(Error::Decode { .. })), "{result:?}");
    }
}

/// Run on a test thread, whose stack is smaller than that of a program.
#[test]
fn very_deep_nesting_does_not_overflow_the_stack() {
    const DEPTH: usize = 50_000;
    let nested = "[".repeat(DEPTH) + &"]".repeat(DEPTH);
    let pdf = Pdf::new()
        .page(&format!("/Nested {nested}"), &text_at(72.0, 700.0, "Here"))
        .build();
    let _ = PdfDecoder.metadata(&pdf);
    let _ = PdfDecoder.decode(pdf.clone());
    let _ = spatial::render_from_bytes(&pdf, &Default::default());
}

/// Each level of a structure tree is visited once, whatever the depth.
#[test]
fn a_deep_structure_tree_is_read_in_time() {
    const DEPTH: usize = 20_000;
    let mut pdf = Pdf::new().page(
        "/StructParents 0",
        "/P << /MCID 0 >> BDC BT /F1 12 Tf 72 700 Td (Here) Tj ET EMC",
    );
    let first = pdf.next();
    let page = first - 1;
    pdf = pdf
        .catalog(&format!(
            "/MarkInfo << /Marked true >> /StructTreeRoot {first} 0 R"
        ))
        .object(format!("<< /Type /StructTreeRoot /K {} 0 R >>", first + 1));
    for level in 1..DEPTH {
        pdf = pdf.object(format!(
            "<< /Type /StructElem /S /Sect /Pg {page} 0 R /K {} 0 R >>",
            first + level + 1
        ));
    }
    let pdf = pdf
        .object(format!("<< /Type /StructElem /S /P /Pg {page} 0 R /K 0 >>"))
        .build();

    let start = std::time::Instant::now();
    let result = decode(pdf);
    let here = |p: &Primitive| p.text_content() == Some("Here");
    assert!(result.primitives.iter().any(here));
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn a_file_cut_in_half_is_reported() {
    let pdf = Pdf::new().page("", &text_at(72.0, 700.0, "Here")).build();
    let end = pdf.windows(5).rposition(|w| w == b"xref\n");
    let cut = pdf[..end.expect("cross-reference table")].to_vec();
    assert!(!has_warning(&decode(pdf), "end marker"));
    assert!(has_warning(&decode(cut), "end marker"));
}
