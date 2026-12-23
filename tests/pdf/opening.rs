//! What a caller learns about a document that is locked, broken or blank.

use olga::api::{Document, Error, Format, detect_file_format};
use olga::output::{markdown, spatial};

use crate::support::pdf::{Pdf, text_at};

/// RC4 40-bit, empty owner password, user password "secret": the keys below
/// match no password this library tries.
const LOCKED: &str = "/Encrypt << /Filter /Standard /V 1 /R 2 /P -4 \
    /O <2055c756c72e1ad702608e8196acad447ad32d17cff583235f6dd15fed7dab67> \
    /U <0000000000000000000000000000000000000000000000000000000000000000> >> \
    /ID [<00112233445566778899aabbccddeeff> <00112233445566778899aabbccddeeff>]";

#[test]
fn a_locked_document_says_so_everywhere() {
    let pdf = Pdf::new()
        .trailer(LOCKED)
        .page("", &text_at(72.0, 700.0, "Secret"))
        .build();
    let opened = Document::open_bytes(pdf.clone(), None);
    assert!(
        matches!(opened, Err(Error::EncryptedDocument)),
        "{opened:?}"
    );
    let text = spatial::render_from_bytes(&pdf, &Default::default());
    assert!(matches!(text, Err(Error::EncryptedDocument)), "{text:?}");
}

#[test]
fn what_is_not_a_pdf_is_an_error_not_an_empty_result() {
    for data in [&b""[..], b"not a PDF", b"<html><body>Hello</body></html>"] {
        assert!(spatial::render_from_bytes(data, &Default::default()).is_err());
        assert!(markdown::render_from_bytes(data, &Default::default()).is_err());
    }
}

#[test]
fn blank_pages_are_counted() {
    let pdf = Pdf::new()
        .page("", "")
        .page("", &text_at(72.0, 700.0, "Second page"))
        .page("", "")
        .build();
    let pages = spatial::render_from_bytes(&pdf, &Default::default()).expect("renders");
    let lines: Vec<&[String]> = pages.iter().map(|page| page.lines.as_slice()).collect();
    assert_eq!(lines, [&[][..], &["Second page".to_string()][..], &[][..]]);

    let doc = Document::open_bytes(pdf, None).expect("opens");
    assert_eq!(doc.text_by_page().into_keys().collect::<Vec<_>>(), [2]);
}

#[test]
fn a_document_without_text_is_not_processable() {
    let doc = Document::open_bytes(Pdf::new().page("", "").build(), None).expect("opens");
    assert!(!doc.is_processable());
    assert_eq!(doc.is_processable(), doc.processability().is_processable);
}

/// The content stream is shorter than its dictionary says and the file stops
/// in the middle of it.
#[test]
fn unreadable_page_content_is_reported() {
    let pdf =
        Pdf::new().object("<< /Filter /FlateDecode /Length 9 >>\nstream\nnot zlib!\nendstream");
    let content = pdf.next() - 1;
    let page = pdf.next();
    let pdf = pdf
        .object(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>"
        ))
        .kid(page)
        .build();
    let doc = Document::open_bytes(pdf, None).expect("opens");
    assert_eq!(doc.text(), "");
    assert!(!doc.warnings().is_empty());
}

#[test]
fn warnings_do_not_depend_on_what_was_read_first() {
    let content = text_at(72.0, 700.0, "Here") + &text_at(72.0, 2000.0, "Hidden");
    let doc = Document::open_bytes(Pdf::new().page("", &content).build(), None).expect("opens");
    assert!(!doc.warnings().is_empty());
    assert_eq!(doc.warnings().len(), doc.processability().warning_count);
}

#[test]
fn the_title_comes_from_the_document_information() {
    let pdf = Pdf::new();
    let info = pdf.next();
    let pdf = pdf
        .object("<< /Title <FEFF00C9007400E9> >>")
        .trailer(&format!("/Info {info} 0 R"))
        .page("", &text_at(72.0, 700.0, "Here"))
        .build();
    let doc = Document::open_bytes(pdf, None).expect("opens");
    assert_eq!(doc.metadata().title.as_deref(), Some("Été"));
}

#[test]
fn content_decides_the_format_before_the_name() {
    let pdf = Pdf::new().page("", "").build();
    let shifted = [b"\xEF\xBB\xBF\n".as_slice(), &pdf].concat();
    let html = b"<html><body>%PDF-1.7</body></html>";
    let fragment = b"<p>no signature</p>";
    let detect = |data: &[u8], name: &str| detect_file_format(data, name.as_ref()).ok();
    assert_eq!(detect(&pdf, "report.docx"), Some(Format::Pdf));
    assert_eq!(detect(&pdf, "report"), Some(Format::Pdf));
    assert_eq!(detect(&shifted, "report"), Some(Format::Pdf));
    assert_eq!(detect(html, "page.pdf"), Some(Format::Html));
    assert_eq!(detect(fragment, "page.html"), Some(Format::Html));
    assert_eq!(detect(fragment, "page.txt"), None);
}
