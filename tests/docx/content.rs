//! What a reader sees in Word must come out, once, in order and in place.

use olga::api::{Document, Format};
use olga::error::WarningKind;
use olga::formats::docx::DocxDecoder;
use olga::model::*;
use olga::traits::{DecodeResult, FormatDecoder};

use crate::support::docx::{
    build_docx, build_docx_with_parts, build_docx_with_parts_and_rels, build_package,
};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0";

fn decode(docx: Vec<u8>) -> DecodeResult {
    DocxDecoder::new().decode(docx).unwrap()
}

fn texts_of(result: &DecodeResult) -> Vec<&str> {
    result
        .primitives
        .iter()
        .filter_map(Primitive::text_content)
        .collect()
}

fn texts(body: &str) -> Vec<String> {
    texts_of(&decode(build_docx(body)))
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn text(body: &str) -> String {
    texts(body).join(" | ")
}

fn p(content: &str) -> String {
    format!("<w:p><w:r><w:t>{content}</w:t></w:r></w:p>")
}

fn role(primitive: &Primitive) -> &HintKind {
    &primitive.hints[0].kind
}

fn image_count(result: &DecodeResult) -> usize {
    result.images.len()
}

#[test]
fn a_text_box_does_not_replace_the_paragraph_around_it() {
    let body = format!(
        "<w:p><w:r><w:t>Before </w:t></w:r>\
         <w:r><mc:AlternateContent>\
           <mc:Choice Requires=\"wps\"><w:drawing><wps:txbx><w:txbxContent>{box_}</w:txbxContent></wps:txbx></w:drawing></mc:Choice>\
           <mc:Fallback><w:pict><v:textbox><w:txbxContent>{box_}</w:txbxContent></v:textbox></w:pict></mc:Fallback>\
         </mc:AlternateContent></w:r>\
         <w:r><w:t>after</w:t></w:r></w:p>",
        box_ = p("Box")
    );
    assert_eq!(texts(&body), ["Box", "Before after"]);

    let cell = format!("<w:tbl><w:tr><w:tc>{body}</w:tc></w:tr></w:tbl>");
    let result = decode(build_docx(&cell));
    assert_eq!(texts_of(&result), ["Box", "Before after"]);
    for primitive in &result.primitives {
        assert!(
            primitive
                .hints
                .iter()
                .any(|h| matches!(h.kind, HintKind::TableCell { row: 0, col: 0, .. }))
        );
    }
}

#[test]
fn one_branch_of_an_alternate_is_read() {
    let alternate = |branches: &str| {
        text(&format!(
            "<mc:AlternateContent>{branches}</mc:AlternateContent>"
        ))
    };
    let choice = |requires: &str, content: &str| {
        format!("<mc:Choice Requires=\"{requires}\">{content}</mc:Choice>")
    };
    let fallback = |content: &str| format!("<mc:Fallback>{content}</mc:Fallback>");

    assert_eq!(alternate(&choice("wps", &p("only"))), "only");
    assert_eq!(
        alternate(&(choice("wps unheard", &p("no")) + &fallback(&p("yes")))),
        "yes"
    );
    assert_eq!(
        alternate(&(choice("wps", &p("first")) + &choice("wps", &p("second")))),
        "first"
    );
    let inner = format!(
        "<mc:AlternateContent>{}{}</mc:AlternateContent>",
        choice("wps", &p("inner")),
        fallback(&p("inner again"))
    );
    assert_eq!(
        alternate(&(choice("wps", &(inner + &p("outer"))) + &fallback(&p("outer again")))),
        "inner | outer"
    );
}

#[test]
fn characters_written_as_elements_are_kept() {
    let body = r#"<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
      <w:r><w:tab/><w:t>A</w:t><w:tab/><w:t>B</w:t><w:br/><w:t>C</w:t><w:cr/><w:t>D</w:t>
        <w:noBreakHyphen/><w:t>E</w:t><w:softHyphen/><w:t>F</w:t><w:ptab/><w:t>G</w:t>
        <w:sym w:font="Wingdings" w:char="F0FC"/><w:sym w:font="Symbol" w:char="F061"/>
        <w:sym w:font="Arial" w:char="00E9"/><w:sym w:font="Wingdings" w:char="F001"/><w:br/></w:r></w:p>"#;
    assert_eq!(text(body), "A\tB\nC\nD-EF\tG✓αé\u{FFFD}");
    assert_eq!(text("<w:p><w:r><w:tab/><w:br/></w:r></w:p>"), "");
    assert_eq!(
        text("<w:p><w:r><w:t><![CDATA[a < b]]></w:t></w:r></w:p>"),
        "a < b"
    );
}

#[test]
fn equations_keep_their_operators() {
    let m = |content: &str| {
        text(&format!(
            "<w:p><w:r><w:t>x: </w:t></w:r>\
             <m:oMath xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\">{content}</m:oMath>\
             <w:r><w:t>.</w:t></w:r></w:p>"
        ))
    };
    let r = |text: &str| format!("<m:r><m:t>{text}</m:t></m:r>");
    assert_eq!(m(&r("A=πr")), "x: A=πr.");
    assert_eq!(
        m(&format!(
            "<m:f><m:num>{}</m:num><m:den>{}</m:den></m:f>",
            r("1"),
            r("n+1")
        )),
        "x: 1/(n+1)."
    );
    assert_eq!(
        m(&format!(
            "<m:sSup><m:e>{}</m:e><m:sup>{}</m:sup></m:sSup>",
            r("x"),
            r("2")
        )),
        "x: x^2."
    );
    assert_eq!(
        m(&format!("<m:rad><m:deg/><m:e>{}</m:e></m:rad>", r("a+b"))),
        "x: √(a+b)."
    );
    assert_eq!(
        m(&format!(
            "<m:nary><m:naryPr><m:chr m:val=\"∑\"/></m:naryPr><m:sub>{}</m:sub><m:sup>{}</m:sup><m:e>{}</m:e></m:nary>",
            r("i=1"),
            r("n"),
            r("i")
        )),
        "x: ∑_(i=1)^n i."
    );
    assert_eq!(
        m(&format!(
            "<m:d><m:dPr><m:begChr m:val=\"[\"/><m:endChr m:val=\"]\"/></m:dPr><m:e>{}</m:e><m:e>{}</m:e></m:d>",
            r("a"),
            r("b")
        )),
        "x: [a|b]."
    );
    // Past the depth limit the characters still come out.
    let deep = "<m:f><m:num>".repeat(5_000) + &r("q") + &"</m:num></m:f>".repeat(5_000);
    assert_eq!(m(&deep), "x: q.");
}

#[test]
fn moved_and_deleted_text_is_where_it_ended_up() {
    let body = r#"<w:p><w:moveFrom w:id="1"><w:r><w:t>clause</w:t></w:r></w:moveFrom><w:r><w:t>a</w:t></w:r></w:p>
      <w:p><w:moveTo w:id="2"><w:r><w:t>clause</w:t></w:r></w:moveTo></w:p>
      <w:p><w:del w:id="3"><w:r><w:t>x</w:t></w:r><w:ins w:id="4"><w:r><w:t>y</w:t></w:r></w:ins><w:r><w:t>z</w:t></w:r></w:del><w:r><w:t>b</w:t></w:r></w:p>"#;
    assert_eq!(texts(body), ["a", "clause", "b"]);
}

#[test]
fn properties_replaced_by_a_tracked_change_do_not_apply() {
    let body = r#"<w:p><w:pPr><w:outlineLvl w:val="0"/><w:pPrChange w:id="1"><w:pPr><w:outlineLvl w:val="4"/></w:pPr></w:pPrChange></w:pPr>
        <w:r><w:rPr><w:i/><w:rPrChange w:id="2"><w:rPr><w:b/></w:rPr></w:rPrChange></w:rPr><w:t>now</w:t></w:r></w:p>
      <w:tbl><w:tr><w:tc><w:tcPr><w:tcPrChange w:id="3"><w:tcPr><w:gridSpan w:val="2"/></w:tcPr></w:tcPrChange></w:tcPr><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
    let result = decode(build_docx(body));
    assert_eq!(role(&result.primitives[0]), &HintKind::Heading { level: 1 });
    assert!(matches!(
        result.primitives[0].kind,
        PrimitiveKind::Text {
            is_bold: false,
            is_italic: true,
            ..
        }
    ));
    assert!(result.primitives[1].hints.iter().any(|h| matches!(
        h.kind,
        HintKind::TableCell {
            col: 0,
            colspan: 1,
            ..
        }
    )));
}

#[test]
fn elements_written_with_an_end_tag_count_too() {
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
      <w:style w:styleId="T"><w:name w:val="T"></w:name><w:pPr><w:outlineLvl w:val="1"></w:outlineLvl></w:pPr></w:style></w:styles>"#;
    let body = r#"<w:p><w:pPr><w:pStyle w:val="T"></w:pStyle></w:pPr><w:r><w:t>a</w:t><w:br></w:br><w:t>b</w:t></w:r></w:p>"#;
    let result = decode(build_docx_with_parts(body, Some(styles), None, &[]));
    assert_eq!(texts_of(&result), ["a\nb"]);
    assert_eq!(role(&result.primitives[0]), &HintKind::Heading { level: 2 });
}

#[test]
fn outline_levels_past_eight_are_body_text() {
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
      <w:style w:styleId="H"><w:name w:val="heading 1"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:style>
      <w:style w:styleId="TOC"><w:name w:val="TOC Heading"/><w:basedOn w:val="H"/><w:pPr><w:outlineLvl w:val="9"/></w:pPr></w:style>
      <w:style w:styleId="Odd"><w:name w:val="Odd"/><w:pPr><w:outlineLvl w:val="255"/></w:pPr></w:style></w:styles>"#;
    let styled = |style: &str, properties: &str| {
        format!(
            "<w:p><w:pPr><w:pStyle w:val=\"{style}\"/>{properties}</w:pPr><w:r><w:t>x</w:t></w:r></w:p>"
        )
    };
    let body = styled("H", "")
        + &styled("TOC", "")
        + &styled("Odd", "")
        + &styled("H", "<w:outlineLvl w:val=\"9\"/>")
        + &styled("Odd", "<w:outlineLvl w:val=\"2\"/>");
    let result = decode(build_docx_with_parts(&body, Some(styles), None, &[]));
    let roles: Vec<&HintKind> = result.primitives.iter().map(role).collect();
    assert_eq!(
        roles,
        [
            &HintKind::Heading { level: 1 },
            &HintKind::Paragraph,
            &HintKind::Paragraph,
            &HintKind::Paragraph,
            &HintKind::Heading { level: 3 },
        ]
    );
}

const NUMBERING: &str = r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="3"></w:start><w:numFmt w:val="decimal"></w:numFmt></w:lvl>
    <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/></w:lvl></w:abstractNum>
  <w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>
  <w:abstractNum w:abstractNumId="2"><w:styleLink w:val="Named"/><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl></w:abstractNum>
  <w:abstractNum w:abstractNumId="3"><w:numStyleLink w:val="Named"/></w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="1"/></w:lvlOverride></w:num>
  <w:num w:numId="3"><w:abstractNumId w:val="1"/></w:num>
  <w:num w:numId="4"><w:abstractNumId w:val="3"/></w:num>
</w:numbering>"#;

fn item(num_id: u32, level: u8) -> String {
    format!(
        "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"{num_id}\"/></w:numPr></w:pPr><w:r><w:t>i</w:t></w:r></w:p>"
    )
}

fn list_numbers(result: &DecodeResult) -> Vec<Option<(bool, u8, Option<i32>)>> {
    result
        .primitives
        .iter()
        .map(|primitive| match role(primitive) {
            HintKind::ListItem {
                depth,
                ordered,
                number,
                ..
            } => Some((*ordered, *depth, *number)),
            _ => None,
        })
        .collect()
}

#[test]
fn list_items_carry_the_number_word_shows() {
    let body = [
        item(1, 0),
        item(1, 1),
        item(1, 1),
        item(1, 0),
        item(1, 1),
        p("between"),
        item(1, 0),
        item(2, 0),
        item(2, 0),
        item(3, 0),
        item(4, 0),
    ]
    .concat();
    let result = decode(build_docx_with_parts(&body, None, Some(NUMBERING), &[]));
    let ordered = |depth, number| Some((true, depth, Some(number)));
    assert_eq!(
        list_numbers(&result),
        [
            ordered(0, 3),
            ordered(1, 1),
            ordered(1, 2),
            ordered(0, 4),
            ordered(1, 1),
            None,
            ordered(0, 5),
            ordered(0, 1),
            ordered(0, 2),
            Some((false, 0, None)),
            ordered(0, 1),
        ]
    );
}

#[test]
fn a_style_puts_its_paragraphs_in_a_list() {
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
      <w:style w:styleId="ListNumber"><w:name w:val="List Number"/><w:pPr><w:numPr><w:numId w:val="4"/></w:numPr></w:pPr></w:style>
      <w:style w:styleId="Derived"><w:name w:val="Derived"/><w:basedOn w:val="ListNumber"/></w:style>
      <w:style w:styleId="H"><w:name w:val="H"/><w:pPr><w:outlineLvl w:val="0"/><w:numPr><w:numId w:val="4"/></w:numPr></w:pPr></w:style></w:styles>"#;
    let styled = |style: &str, properties: &str| {
        format!(
            "<w:p><w:pPr><w:pStyle w:val=\"{style}\"/>{properties}</w:pPr><w:r><w:t>x</w:t></w:r></w:p>"
        )
    };
    let body = styled("ListNumber", "")
        + &styled("Derived", "")
        + &styled("Derived", "<w:numPr><w:numId w:val=\"0\"/></w:numPr>")
        + &styled("H", "");
    let result = decode(build_docx_with_parts(
        &body,
        Some(styles),
        Some(NUMBERING),
        &[],
    ));
    assert_eq!(
        list_numbers(&result),
        [
            Some((true, 0, Some(1))),
            Some((true, 0, Some(2))),
            None,
            None
        ]
    );
    assert_eq!(role(&result.primitives[3]), &HintKind::Heading { level: 1 });
}

#[test]
fn a_page_break_splits_the_paragraph_it_is_in() {
    let body = item(1, 0).replace(
        "<w:t>i</w:t>",
        "<w:t>before</w:t><w:br w:type=\"page\"/><w:t>after</w:t>",
    ) + &item(1, 0);
    let result = decode(build_docx_with_parts(&body, None, Some(NUMBERING), &[]));
    let placed: Vec<(&str, u32)> = result
        .primitives
        .iter()
        .map(|primitive| (primitive.text_content().unwrap(), primitive.page))
        .collect();
    assert_eq!(placed, [("before", 0), ("after", 1), ("i", 1)]);
    assert_eq!(
        list_numbers(&result),
        [Some((true, 0, Some(3))), None, Some((true, 0, Some(4)))]
    );
}

#[test]
fn each_hyperlink_covers_its_own_words() {
    let rels = [
        r#"<Relationship Id="a" Type="t/hyperlink" Target="https://a.org" TargetMode="External"/>"#,
        r#"<Relationship Id="b" Type="t/hyperlink" Target="https://b.org" TargetMode="External"/>"#,
    ];
    let link = |id: &str, runs: &str| format!("<w:hyperlink r:id=\"{id}\">{runs}</w:hyperlink>");
    let run = |text: &str| format!("<w:r><w:t>{text}</w:t></w:r>");
    let body = format!(
        "<w:p>{}{}{}{}</w:p><w:p>{}</w:p>",
        run("See "),
        link("a", &(run("the ") + &run("terms"))),
        run(" and "),
        link("b", &run("policy")),
        link("a", &run("Contact")),
    );
    let docx = build_docx_with_parts_and_rels(&body, None, None, &rels, &[]);
    let doc = Document::open_bytes(docx, Some(Format::Docx)).unwrap();
    assert_eq!(
        doc.markdown().trim(),
        "See [the terms](https://a.org) and [policy](https://b.org)\n\n[Contact](https://a.org)"
    );
}

#[test]
fn images_are_found_however_they_are_written() {
    let drawing = |blip: &str| {
        format!(
            "<w:p><w:r><w:drawing><wp:docPr id=\"1\" descr=\"alt\"/>{blip}</w:drawing></w:r></w:p>"
        )
    };
    let body = drawing(r#"<a:blip r:embed="rel"/>"#)
        + &drawing(r#"<a:blip r:embed="root"><a:extLst><a:ext uri="u"/></a:extLst></a:blip>"#)
        + r#"<w:p><w:r><w:pict><v:shape alt="alt"><v:imagedata r:id="up"/></v:shape></w:pict></w:r></w:p>"#;
    let rels = [
        r#"<Relationship Id="rel" Type="t/image" Target="media/a.png"/>"#,
        r#"<Relationship Id="root" Type="t/image" Target="/word/media/a.png"/>"#,
        r#"<Relationship Id="up" Type="t/image" Target="../media/b.png"/>"#,
        r#"<Relationship Id="h" Type="t/header" Target="/word/header1.xml"/>"#,
    ];
    let header = format!(
        "<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{}</w:hdr>",
        p("Top")
    );
    let result = decode(build_docx_with_parts_and_rels(
        &body,
        None,
        None,
        &rels,
        &[
            ("word/media/a.png", PNG),
            ("media/b.png", PNG),
            ("word/header1.xml", header.as_bytes()),
        ],
    ));
    assert_eq!(image_count(&result), 3);
    assert!(
        result
            .images
            .iter()
            .all(|image| image.alt_text.as_deref() == Some("alt") && *image.data == *PNG)
    );
    assert_eq!(texts_of(&result), ["Top"]);
}

#[test]
fn an_image_used_many_times_is_held_once() {
    let body =
        r#"<w:p><w:r><w:pict><v:shape><v:imagedata r:id="i"/></v:shape></w:pict></w:r></w:p>"#
            .repeat(50);
    let result = decode(build_docx_with_parts_and_rels(
        &body,
        None,
        None,
        &[r#"<Relationship Id="i" Type="t/image" Target="media/a.png"/>"#],
        &[("word/media/a.png", PNG)],
    ));
    assert_eq!(result.images.len(), 50);
    let first = &result.images[0].data;
    assert!(
        result
            .images
            .iter()
            .all(|image| std::sync::Arc::ptr_eq(&image.data, first))
    );
}

#[test]
fn an_embedded_object_with_a_preview_has_one_image() {
    let body = r#"<w:p><w:r><w:object><v:shape><v:imagedata r:id="i"/></v:shape>
        <o:OLEObject xmlns:o="urn:schemas-microsoft-com:office:office" r:id="x"/></w:object></w:r></w:p>"#;
    let result = decode(build_docx_with_parts_and_rels(
        body,
        None,
        None,
        &[r#"<Relationship Id="i" Type="t/image" Target="media/a.png"/>"#],
        &[("word/media/a.png", PNG)],
    ));
    assert_eq!(image_count(&result), 1);
    assert_eq!(*result.images[0].data, *PNG);
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.kind == WarningKind::UnsupportedElement)
    );
}

#[test]
fn content_that_is_not_extracted_is_announced() {
    let body = r#"<w:p><w:r><w:drawing><dgm:relIds xmlns:dgm="d" r:dm="x"/></w:drawing></w:r></w:p><w:altChunk r:id="y"/>"#;
    let result = decode(build_docx(body));
    let announced: Vec<&str> = result
        .warnings
        .iter()
        .filter(|w| w.kind == WarningKind::UnsupportedElement)
        .map(|w| w.message.as_str())
        .collect();
    assert_eq!(announced.len(), 2);
    assert!(announced[0].contains("SmartArt"));
    assert!(announced[1].contains("altChunk"));
}

#[test]
fn the_vocabulary_is_told_by_its_namespace() {
    const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let read = |document: String| {
        texts_of(&decode(build_package(&[(
            "word/document.xml",
            document.as_bytes(),
        )])))
        .join("|")
    };
    assert_eq!(
        read(format!(
            "<x:document xmlns:x=\"{WORD}\"><x:body><x:p><x:r><x:t>prefixed</x:t></x:r></x:p></x:body></x:document>"
        )),
        "prefixed"
    );
    assert_eq!(
        read(format!(
            "<document xmlns=\"{WORD}\"><p><r><t>de</t><o xmlns=\"other\"><t>NO</t></o><t>fault</t></r></p></document>"
        )),
        "default"
    );
    assert_eq!(
        read(
            "<w:document xmlns:w=\"http://purl.oclc.org/ooxml/wordprocessingml/main\"><w:p><w:r><w:t>strict</w:t></w:r></w:p></w:document>"
                .to_string()
        ),
        "strict"
    );
}

#[test]
fn a_utf_16_document_is_read() {
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{}</w:document>",
        p("été")
    );
    let bytes: Vec<u8> = std::iter::once(0xFEFF)
        .chain(xml.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    let result = decode(build_package(&[("word/document.xml", &bytes)]));
    assert_eq!(texts_of(&result), ["été"]);
}

#[test]
fn the_document_part_may_have_any_name() {
    let document = format!(
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{}</w:document>",
        p("found")
    );
    let rels = r#"<Relationships><Relationship Id="r" Type="x/officeDocument" Target="/doc/main.xml"/></Relationships>"#;
    let result = decode(build_package(&[
        ("_rels/.rels", rels.as_bytes()),
        ("doc/main.xml", document.as_bytes()),
    ]));
    assert_eq!(texts_of(&result), ["found"]);
}

#[test]
fn a_document_cut_short_keeps_what_was_read() {
    let document = "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>last</w:t></x>";
    let result = decode(build_package(&[("word/document.xml", document.as_bytes())]));
    assert_eq!(texts_of(&result), ["cell", "last"]);
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.message.contains("XML parse error"))
    );
}
