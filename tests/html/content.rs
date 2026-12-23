//! No authored text is lost, repeated or run together, wherever it stands.

use olga::api::{Document, Format};
use olga::model::*;

use crate::support::html::{decode_html, text_primitives};

fn texts(html: &str) -> Vec<String> {
    text_primitives(&decode_html(html))
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn markdown(html: &str) -> String {
    Document::open_bytes(html.as_bytes().to_vec(), Some(Format::Html))
        .expect("open")
        .markdown()
}

fn has_hint(primitive: &Primitive, expected: impl Fn(&HintKind) -> bool) -> bool {
    primitive.hints.iter().any(|hint| expected(&hint.kind))
}

fn find<'a>(primitives: &'a [Primitive], text: &str) -> &'a Primitive {
    primitives
        .iter()
        .find(|p| p.text_content() == Some(text))
        .unwrap_or_else(|| panic!("no primitive with text {text:?}"))
}

#[test]
fn blocks_nested_in_a_cell_an_item_or_a_quote_are_kept_apart() {
    assert_eq!(
        texts(
            "<table><tr><td><p>10</p><p>20</p></td><td><div>Rue A</div><div>75001 Paris</div></td></tr></table>\
             <ul><li><p>a</p><p>b</p></li></ul>\
             <blockquote><p>one.</p><p>two.</p></blockquote>\
             <dl><dd>x<div>y</div></dd></dl>"
        ),
        ["10\n20", "Rue A\n75001 Paris", "a\nb", "one.\ntwo.", "x\ny"]
    );
}

#[test]
fn lists_nested_in_other_blocks_keep_their_items() {
    let result = decode_html(
        "<blockquote><p>q1</p><ul><li>in quote</li></ul>q2</blockquote>\
         <dl><dt>term</dt><dd>def<ul><li>in dd</li></ul></dd></dl>\
         <table><tr><td>cell<ul><li>in cell</li></ul></td><td>next</td></tr></table>",
    );
    assert_eq!(
        text_primitives(&result),
        [
            "q1",
            "in quote",
            "q2",
            "term",
            "def",
            "in dd",
            "cell\nin cell",
            "next"
        ]
    );
    for (text, depth) in [("in quote", 0), ("term", 0), ("def", 1), ("in dd", 2)] {
        assert!(
            has_hint(find(&result.primitives, text), |hint| matches!(
                hint,
                HintKind::ListItem { depth: d, .. } if *d == depth
            )),
            "{text} should be a list item of depth {depth}"
        );
    }
}

#[test]
fn text_around_a_nested_list_stays_in_its_item() {
    assert_eq!(
        texts("<ul><li>before<ul><li>nested</li></ul>after</li><li>next</li></ul>"),
        ["before\nafter", "nested", "next"]
    );
}

#[test]
fn nested_tables_follow_the_table_they_sit_in() {
    let result = decode_html(
        "<table>\
         <tr><td>a<table><tr><td>inner</td></tr></table>b</td><td>c</td></tr>\
         <tr><td>d</td></tr>\
         </table><p>end</p>",
    );
    assert_eq!(text_primitives(&result), ["a\nb", "c", "d", "inner", "end"]);
    assert!(has_hint(find(&result.primitives, "d"), |hint| matches!(
        hint,
        HintKind::TableCell { row: 1, col: 0, .. }
    )));
}

#[test]
fn a_table_marked_as_layout_is_read_as_plain_blocks() {
    let result = decode_html(
        "<table role=presentation><tr><td><h1>News</h1><p>Hello</p></td><td>loose</td></tr>\
         <tr><td><table><tr><td>data</td></tr></table></td></tr></table>",
    );
    assert_eq!(text_primitives(&result), ["News", "Hello", "loose", "data"]);
    assert!(has_hint(find(&result.primitives, "News"), |hint| matches!(
        hint,
        HintKind::Heading { level: 1 }
    )));
    assert!(has_hint(
        find(&result.primitives, "loose"),
        |hint| matches!(hint, HintKind::Paragraph)
    ));
    assert!(has_hint(find(&result.primitives, "data"), |hint| matches!(
        hint,
        HintKind::TableCell { row: 0, col: 0, .. }
    )));
}

#[test]
fn loose_text_is_kept_in_document_order() {
    assert_eq!(
        texts(
            "<section>s1<p>p</p>s2</section>\
             <details><summary>Question?</summary>The answer is 42.</details>\
             <form>Name: <b>Total due</b> <p>x</p></form>\
             <fieldset><legend>Legend</legend>field</fieldset>\
             <figure>fig<figcaption>Caption</figcaption></figure>\
             <address>Address</address><center>Center</center>\
             <my-card>custom</my-card>"
        ),
        [
            "s1",
            "p",
            "s2",
            "Question?",
            "The answer is 42.",
            "Name: Total due",
            "x",
            "Legend",
            "field",
            "fig",
            "Caption",
            "Address",
            "Center",
            "custom"
        ]
    );
}

#[test]
fn an_inline_wrapper_around_blocks_does_not_glue_them() {
    assert_eq!(
        texts("<body>a<span>b<div>c</div>d</span>e<span style='display:block'>f</span></body>"),
        ["ab", "c", "de", "f"]
    );
}

#[test]
fn links_inside_text_are_reported_on_it() {
    let result = decode_html(
        "<div>See <a href='https://x.org'>the terms</a> before signing.</div>\
         <ul><li><a href='https://y.org'>y</a></li></ul>\
         <a href='https://z.org'><p>one</p><p>two</p></a>",
    );
    for (text, target) in [
        ("See the terms before signing.", "https://x.org"),
        ("y", "https://y.org"),
        ("one", "https://z.org"),
        ("two", "https://z.org"),
    ] {
        assert!(
            has_hint(find(&result.primitives, text), |hint| matches!(
                hint,
                HintKind::Link { url, .. } if url == target
            )),
            "{text} should link to {target}"
        );
    }
}

#[test]
fn a_run_of_links_yields_one_block_per_link() {
    let result = decode_html("<nav><a href=/a>Home</a><a href=/b>About us</a></nav>");
    assert_eq!(text_primitives(&result), ["Home", "About us"]);
    assert_eq!(
        texts("<p><a href=/a>Do</a><a href=/a>cument</a></p>"),
        ["Document"]
    );
    assert_eq!(
        texts("<p><a href=/a>One</a><a href=/b>Two</a></p>"),
        ["One Two"]
    );
}

fn images(html: &str) -> Vec<(Option<String>, Vec<HintKind>)> {
    decode_html(html)
        .primitives
        .iter()
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Image { alt_text, .. } => Some((
                alt_text.clone(),
                p.hints.iter().map(|hint| hint.kind.clone()).collect(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn images_inside_text_are_emitted_after_it() {
    let result = decode_html(
        "<p>text <img alt=Photo> more</p><p><img alt=Icon> label</p>\
         <ul><li>one <img alt=Mark></li><li>two</li></ul>",
    );
    let order: Vec<String> = result
        .primitives
        .iter()
        .map(|p| match &p.kind {
            PrimitiveKind::Image { alt_text, .. } => format!("[{}]", alt_text.as_deref().unwrap()),
            _ => p.text_content().unwrap_or_default().to_string(),
        })
        .collect();
    assert_eq!(
        order,
        [
            "text more",
            "[Photo]",
            "[Icon]",
            "label",
            "one",
            "two",
            "[Mark]"
        ]
    );
    assert_eq!(result.images.len(), 3);
}

#[test]
fn an_image_in_a_cell_belongs_to_that_cell() {
    let found = images(
        "<table><tr><td>a</td><td colspan=2><img alt=Only></td></tr>\
         <tr><td>b<img alt=With></td></tr></table>",
    );
    assert_eq!(found[0].0.as_deref(), Some("Only"));
    assert!(matches!(
        found[0].1[..],
        [
            HintKind::TableCell {
                row: 0,
                col: 1,
                colspan: 2,
                ..
            },
            HintKind::InTable { .. }
        ]
    ));
    assert_eq!(found[1].0.as_deref(), Some("With"));
    assert!(matches!(
        found[1].1[..],
        [
            HintKind::ContainedInTableCell { row: 1, col: 0, .. },
            HintKind::InTable { .. }
        ]
    ));
}

#[test]
fn form_controls_show_their_text() {
    let result = decode_html(
        "<label>Name <input value='Jane Doe'></label>\
         <select><optgroup label=Fruit><option>Apple</option></optgroup><option>Other</option></select>\
         <input type=submit value=Send><textarea>line 1\nline 2</textarea>\
         <input type=password value=hunter2><textarea placeholder=Message></textarea>",
    );
    assert_eq!(
        text_primitives(&result),
        [
            "Name Jane Doe",
            "Fruit",
            "Apple",
            "Other",
            "Send",
            "line 1\nline 2",
            "Message"
        ]
    );
    assert!(has_hint(find(&result.primitives, "Apple"), |hint| {
        matches!(hint, HintKind::ListItem { depth: 1, .. })
    }));
}

#[test]
fn controls_inside_text_stay_in_the_sentence() {
    assert_eq!(
        texts("<p>Press <button>Save</button><button>Quit</button>.</p>"),
        ["Press Save Quit."]
    );
}

#[test]
fn an_important_declaration_hides_like_any_other() {
    assert_eq!(
        texts(
            "<p style='display:none !important'>hidden</p>\
             <p style='display:none!important; display:block'>hidden</p>\
             <p style='display:none; display:block'>shown</p>"
        ),
        ["shown"]
    );
}

#[test]
fn a_rowspan_of_zero_reaches_the_end_of_its_row_group() {
    let result = decode_html(
        "<table><tbody><tr><td rowspan=0>all</td><td>1</td></tr><tr><td>2</td></tr></tbody>\
         <tbody><tr><td>free</td></tr></tbody></table>",
    );
    assert!(has_hint(find(&result.primitives, "all"), |hint| matches!(
        hint,
        HintKind::TableCell { rowspan: 2, .. }
    )));
    assert!(has_hint(find(&result.primitives, "2"), |hint| matches!(
        hint,
        HintKind::TableCell { row: 1, col: 1, .. }
    )));
    assert!(has_hint(find(&result.primitives, "free"), |hint| matches!(
        hint,
        HintKind::TableCell { row: 2, col: 0, .. }
    )));
}

#[test]
fn overlapping_spans_leave_only_free_columns() {
    let result = decode_html(
        "<table><tr><td>a</td><td rowspan=3 colspan=2>b</td><td rowspan=2>c</td></tr>\
         <tr><td>d</td><td>e</td></tr><tr><td>f</td><td>g</td></tr></table>",
    );
    for (text, expected) in [("e", (1, 4)), ("f", (2, 0)), ("g", (2, 3))] {
        assert!(
            has_hint(find(&result.primitives, text), |hint| matches!(
                hint,
                HintKind::TableCell { row, col, .. } if (*row, *col) == expected
            )),
            "{text} should be at {expected:?}"
        );
    }
}

#[test]
fn many_wide_spans_are_placed_quickly() {
    let cell = "<td rowspan=65534 colspan=1000>a</td>";
    let html = format!(
        "<table><tr>{}</tr>{}</table>",
        cell.repeat(2_000),
        "<tr><td>b</td></tr>".repeat(200)
    );
    let started = std::time::Instant::now();
    assert_eq!(decode_html(&html).primitives.len(), 2_200);
    assert!(started.elapsed().as_secs() < 20);
}

#[test]
fn deep_nesting_is_read_to_the_bottom() {
    for (open, close, depth) in [
        ("<span>", "</span>", 50_000),
        ("<div>", "</div>", 1_000),
        ("<ul><li>", "</li></ul>", 500),
        ("<section>", "</section>", 1_000),
        ("<table><tr><td>", "</td></tr></table>", 300),
        ("<blockquote>", "</blockquote>", 1_000),
    ] {
        let html = format!("{}bottom{}", open.repeat(depth), close.repeat(depth));
        assert!(markdown(&html).contains("bottom"), "lost in {open}");
    }
}

#[test]
fn legacy_encodings_are_decoded() {
    let doc = |bytes: &[u8]| {
        Document::open_bytes(bytes.to_vec(), Some(Format::Html))
            .expect("open")
            .text()
    };
    assert!(
        doc(b"<html><head><meta charset=windows-1252></head><p>caf\xe9 \x80</p>")
            .contains("café €")
    );
    let utf16: Vec<u8> = "\u{feff}<html><p>naïve</p></html>"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    assert!(doc(&utf16).contains("naïve"));
}

#[test]
fn markdown_nests_lists_and_quotes_code_as_written() {
    assert_eq!(
        markdown("<ul><li>a<ol><li>x</li><li>y</li></ol></li><li>b<p>c</p></li></ul>"),
        "- a\n    1. x\n    2. y\n- b\n  c"
    );
    assert_eq!(
        markdown("<pre>    indented\n  less\n```\n</pre>"),
        "````\n    indented\n  less\n```\n````"
    );
}

#[test]
fn markdown_text_cannot_be_mistaken_for_syntax() {
    assert_eq!(
        markdown("<table><tr><td>a|b</td><td><p>1</p><p>2</p></td></tr></table>"),
        "| a\\|b | 1<br>2 |\n| ---- | ------ |"
    );
    assert_eq!(
        markdown("<p># not a title</p><p>---</p><h2>a<br>b</h2>"),
        "\\# not a title\n\n\\---\n\n## a b"
    );
}

#[test]
fn wide_merged_cells_add_no_empty_columns() {
    assert_eq!(
        markdown("<table><tr><td colspan=500>Title</td></tr><tr><td>a</td><td>b</td></tr></table>"),
        "| Title |     |\n| ----- | --- |\n| a     | b   |"
    );
}

#[test]
fn each_link_of_a_paragraph_is_reported_with_its_own_words() {
    let doc = Document::open_bytes(
        b"<p>See <a href='https://a.org'>the terms</a> and <a href='https://b.org'>our <b>policy</b></a>.</p>\
          <p><a href='https://c.org'>Contact</a></p>"
            .to_vec(),
        Some(Format::Html),
    )
    .expect("open");
    let links: Vec<(String, String)> = doc
        .links()
        .into_iter()
        .map(|link| (link.text, link.url))
        .collect();
    assert_eq!(
        links,
        [
            ("the terms".to_string(), "https://a.org".to_string()),
            ("our policy".to_string(), "https://b.org".to_string()),
            ("Contact".to_string(), "https://c.org".to_string()),
        ]
    );
}

#[test]
fn header_cells_keep_their_row() {
    assert_eq!(
        markdown(
            "<table><tr><th>Name</th><td>Dupont</td></tr><tr><th>Age</th><td>42</td></tr>\
             <tr><th>City</th><td>Paris</td></tr></table>"
        ),
        "| Name | Dupont |\n| ---- | ------ |\n| Age  | 42     |\n| City | Paris  |"
    );
    assert_eq!(
        markdown(
            "<table><thead><tr><th>G1</th><th>G2</th></tr><tr><th>s1</th><th>s2</th></tr></thead>\
             <tr><td>1</td><td>2</td></tr></table>"
        ),
        "| G1  | G2  |\n| --- | --- |\n| s1  | s2  |\n| 1   | 2   |"
    );
}

#[test]
fn tables_that_follow_each_other_or_nest_stay_apart() {
    assert_eq!(
        markdown(
            "<table><tr><td></td><td>a</td></tr></table>\
             <table><tr><td>b</td><td><table><tr><td>in</td></tr></table></td></tr><tr><td>c</td></tr></table>"
        ),
        "| a   |\n| --- |\n\n| b   |\n| --- |\n| c   |\n\n| in  |\n| --- |"
    );
}

#[test]
fn list_items_keep_the_numbers_of_the_source() {
    assert_eq!(
        markdown(
            "<ol start=5><li>five<ul><li>x</li></ul></li><li>six</li><li value=9>nine</li><li>ten</li></ol>\
             <ol><li>one</li></ol><ol reversed><li>b</li><li>a</li></ol>"
        ),
        "5. five\n    - x\n6. six\n9. nine\n10. ten\n\n1. one\n\n2. b\n1. a"
    );
}

#[test]
fn a_huge_cell_does_not_widen_the_other_rows() {
    let long = "x".repeat(100_000);
    let html = format!(
        "<table><tr><td>{long}</td></tr>{}</table>",
        "<tr><td>a</td></tr>".repeat(200)
    );
    assert!(markdown(&html).len() < 200_000);
}

#[test]
fn rows_that_share_no_column_do_not_multiply() {
    let rows: String = (1..=1_000)
        .map(|span| format!("<tr><td colspan={span}>a</td><td>b{span}</td></tr>"))
        .collect();
    let rendered = markdown(&format!("<table>{rows}</table>"));
    assert!(rendered.len() < 100_000, "{}", rendered.len());
    assert!(rendered.contains("b1000"));
}
