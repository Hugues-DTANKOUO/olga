//! Boxes are fractions of the page as a reader sees it, top left first.
//!
//! Every page here shows the same picture, 612 x 792 points: "Here" at 100
//! points from the left and 200 from the top, a rule 300 points long from
//! (100, 400) to the right, and a link over the word. Only the way the file
//! describes it changes.

use olga::formats::pdf::PdfDecoder;
use olga::model::{BoundingBox, HintKind, Primitive, PrimitiveKind};
use olga::traits::{DecodeResult, FormatDecoder};

use crate::support::pdf::Pdf;

const PAGE: (f32, f32) = (612.0, 792.0);

/// The picture, drawn through a matrix that maps upright page space, with y
/// pointing up, onto the space of the file.
fn picture([a, b, c, d, e, f]: [f32; 6]) -> (String, String) {
    let content = format!(
        "q {a} {b} {c} {d} {e} {f} cm\n\
         BT /F1 12 Tf 1 0 0 1 100 592 Tm (Here) Tj ET\n\
         2 w 100 392 m 400 392 l S Q\n"
    );
    let at = |x: f32, y: f32| (a * x + c * y + e, b * x + d * y + f);
    let ((x0, y0), (x1, y1)) = (at(98.0, 588.0), at(130.0, 606.0));
    let link = format!(
        "<< /Type /Annot /Subtype /Link /Rect [{x0} {y0} {x1} {y1}] \
         /A << /S /URI /URI (https://example.org/) >> >>"
    );
    (content, link)
}

fn decode(entries: &str, tree: &str, matrix: [f32; 6]) -> DecodeResult {
    let (content, link) = picture(matrix);
    let entries = format!("{entries} /Annots [{link}]");
    let pdf = Pdf::new().tree(tree).page(&entries, &content).build();
    PdfDecoder.decode(pdf).expect("the PDF opens")
}

fn points(bbox: &BoundingBox) -> [f32; 4] {
    [
        bbox.x * PAGE.0,
        bbox.y * PAGE.1,
        bbox.width * PAGE.0,
        bbox.height * PAGE.1,
    ]
}

fn assert_near(what: &str, got: [f32; 4], want: [f32; 4]) {
    let near = got.iter().zip(&want).all(|(g, w)| (g - w).abs() < 1.5);
    assert!(near, "{what}: {got:?} instead of {want:?}");
}

fn assert_shows_the_picture(what: &str, result: &DecodeResult) {
    let dims = result.metadata.page_dimensions[0];
    let size = (dims.effective_width, dims.effective_height);
    assert_eq!(size, PAGE, "{what}: page size");

    let text = find(
        result,
        |kind| matches!(kind, PrimitiveKind::Text { content, .. } if content == "Here"),
    );
    assert_near(what, points(&text.bbox), [100.0, 188.0, 25.3, 12.0]);
    assert!(
        text.hints.iter().any(
            |hint| matches!(&hint.kind, HintKind::Link { url, .. } if url == "https://example.org/")
        ),
        "{what}: the link lies over the word"
    );

    let rule = find(result, |kind| matches!(kind, PrimitiveKind::Line { .. }));
    assert_near(what, points(&rule.bbox), [100.0, 400.0, 300.0, 2.0]);
}

fn find(result: &DecodeResult, wanted: impl Fn(&PrimitiveKind) -> bool) -> &Primitive {
    result
        .primitives
        .iter()
        .find(|primitive| wanted(&primitive.kind))
        .unwrap_or_else(|| panic!("missing from {:?}", result.primitives))
}

const LANDSCAPE: &str = "/MediaBox [0 0 792 612]";

/// `/Rotate` turns the page clockwise, so the file draws it turned the other
/// way round.
const TURNED: [(i32, &str, [f32; 6]); 6] = [
    (0, "", [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
    (90, LANDSCAPE, [0.0, 1.0, -1.0, 0.0, 792.0, 0.0]),
    (180, "", [-1.0, 0.0, 0.0, -1.0, 612.0, 792.0]),
    (270, LANDSCAPE, [0.0, -1.0, 1.0, 0.0, 0.0, 612.0]),
    (-90, LANDSCAPE, [0.0, -1.0, 1.0, 0.0, 0.0, 612.0]),
    (450, LANDSCAPE, [0.0, 1.0, -1.0, 0.0, 792.0, 0.0]),
];

#[test]
fn a_turned_page_reads_as_displayed() {
    for (rotate, media_box, matrix) in TURNED {
        let result = decode(&format!("{media_box} /Rotate {rotate}"), "", matrix);
        assert_shows_the_picture(&format!("/Rotate {rotate}"), &result);
    }
}

#[test]
fn rotation_and_page_box_are_inherited() {
    let result = decode(
        "",
        &format!("{LANDSCAPE} /Rotate 90"),
        [0.0, 1.0, -1.0, 0.0, 792.0, 0.0],
    );
    assert_shows_the_picture("inherited", &result);
}

#[test]
fn positions_start_at_the_crop_box() {
    let result = decode(
        "/MediaBox [-50 -50 900 1000] /CropBox [30 40 642 832]",
        "",
        [1.0, 0.0, 0.0, 1.0, 30.0, 40.0],
    );
    assert_shows_the_picture("crop box", &result);

    let result = decode(
        "/MediaBox [0 0 900 1000] /CropBox [30 40 822 652] /Rotate 90",
        "",
        [0.0, 1.0, -1.0, 0.0, 822.0, 40.0],
    );
    assert_shows_the_picture("turned crop box", &result);
}

#[test]
fn a_user_unit_scales_the_page_not_the_fractions() {
    let result = decode(
        "/MediaBox [0 0 306 396] /UserUnit 2",
        "",
        [0.5, 0.0, 0.0, 0.5, 0.0, 0.0],
    );
    assert_shows_the_picture("user unit", &result);
}

#[test]
fn text_outside_the_page_is_left_out_and_reported() {
    let content = "BT /F1 12 Tf 1 0 0 1 100 592 Tm (Here) Tj ET\n\
                   BT /F1 12 Tf 1 0 0 1 100 2000 Tm (Hidden) Tj ET\n";
    let pdf = Pdf::new().page("", content).build();
    let result = PdfDecoder.decode(pdf).expect("opens");
    let texts: Vec<&str> = result
        .primitives
        .iter()
        .filter_map(|p| p.text_content())
        .collect();
    assert_eq!(texts, ["Here"]);
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.message.contains("6 character(s) placed outside")),
        "{:?}",
        result.warnings
    );
}
