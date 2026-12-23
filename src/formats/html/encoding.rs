//! Byte-to-text decoding for HTML documents.
//!
//! Follows the WHATWG order: byte-order mark, then the encoding declared in
//! the document, then windows-1252. A document that is already valid UTF-8 is
//! taken as such whatever it declares: legacy single-byte text with non-ASCII
//! characters practically never forms valid UTF-8 sequences.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};

use crate::error::{Warning, WarningKind};

/// How far into the document an encoding declaration is searched for.
/// The specification requires it within the first 1024 bytes; real documents
/// put long comments or scripts before it.
const PRESCAN_BYTES: usize = 8192;

pub(super) fn decode_html_bytes<'a>(data: &'a [u8], warnings: &mut Vec<Warning>) -> Cow<'a, str> {
    if let Some((encoding, bom_len)) = Encoding::for_bom(data) {
        return decode_with(encoding, &data[bom_len..], warnings);
    }
    match data {
        [b'<', 0, ..] => return decode_with(UTF_16LE, data, warnings),
        [0, b'<', ..] => return decode_with(UTF_16BE, data, warnings),
        _ => {}
    }

    // ISO-2022-JP is the one supported encoding whose bytes are all ASCII; it
    // is recognisable by its escape sequences.
    let is_escape_encoded = data.contains(&0x1b);
    if !is_escape_encoded && let Ok(text) = std::str::from_utf8(data) {
        return Cow::Borrowed(text);
    }

    let encoding = match declared_encoding(&data[..data.len().min(PRESCAN_BYTES)]) {
        Some(encoding) => encoding,
        None if is_escape_encoded && std::str::from_utf8(data).is_ok() => UTF_8,
        None => {
            warnings.push(Warning {
                kind: WarningKind::HeuristicInference,
                message:
                    "HTML declares no encoding and is not valid UTF-8; decoded as windows-1252"
                        .to_string(),
                page: Some(0),
            });
            WINDOWS_1252
        }
    };
    decode_with(encoding, data, warnings)
}

fn decode_with<'a>(
    encoding: &'static Encoding,
    bytes: &'a [u8],
    warnings: &mut Vec<Warning>,
) -> Cow<'a, str> {
    let (text, had_errors) = encoding.decode_without_bom_handling(bytes);
    if had_errors {
        warnings.push(Warning {
            kind: WarningKind::PartialExtraction,
            message: format!(
                "HTML contains bytes that are not valid {}; they were replaced by U+FFFD",
                encoding.name()
            ),
            page: Some(0),
        });
    }
    text
}

/// Read the encoding named by `<meta charset>`, `<meta http-equiv content>` or
/// an XML declaration.
fn declared_encoding(head: &[u8]) -> Option<&'static Encoding> {
    let mut rest = head;
    while let Some(open) = rest.iter().position(|&b| b == b'<') {
        rest = &rest[open..];
        if rest.starts_with(b"<!--") {
            let end = find(rest, b"-->")?;
            rest = &rest[end + 3..];
            continue;
        }
        let end = rest.iter().position(|&b| b == b'>').unwrap_or(rest.len());
        let tag = rest[..end].to_ascii_lowercase();
        let label = if tag.starts_with(b"<meta") {
            label_after(&tag, b"charset")
        } else if tag.starts_with(b"<?xml") {
            label_after(&tag, b"encoding")
        } else {
            None
        };
        if let Some(encoding) = label.and_then(Encoding::for_label) {
            // An ASCII-readable declaration cannot itself be UTF-16.
            let is_utf16 = encoding == UTF_16LE || encoding == UTF_16BE;
            return Some(if is_utf16 { UTF_8 } else { encoding });
        }
        rest = &rest[end..];
    }
    None
}

fn label_after<'t>(tag: &'t [u8], key: &[u8]) -> Option<&'t [u8]> {
    let mut rest = tag;
    loop {
        rest = &rest[find(rest, key)? + key.len()..];
        let value = rest.trim_ascii_start();
        if let Some(value) = value.strip_prefix(b"=") {
            let value = value.trim_ascii_start();
            let value = match value.first() {
                Some(b'"' | b'\'') => &value[1..],
                _ => value,
            };
            let end = value
                .iter()
                .position(|b| matches!(b, b'"' | b'\'' | b';' | b'/') || b.is_ascii_whitespace())
                .unwrap_or(value.len());
            return Some(&value[..end]);
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(data: &[u8]) -> (String, Vec<Warning>) {
        let mut warnings = Vec::new();
        let text = decode_html_bytes(data, &mut warnings).into_owned();
        (text, warnings)
    }

    #[test]
    fn declared_single_byte_encoding_is_honoured() {
        let (text, warnings) = decode(b"<meta charset=\"iso-8859-2\"><p>\xb1</p>");
        assert!(text.contains('\u{105}'));
        assert!(warnings.is_empty());
        let (text, _) = decode(
            b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1251\">\xcf",
        );
        assert!(text.ends_with('\u{41f}'));
    }

    #[test]
    fn a_commented_out_declaration_is_ignored() {
        let (text, _) = decode(b"<!-- <meta charset=windows-1251> --><meta charset=latin1>\xe9");
        assert!(text.ends_with('\u{e9}'));
    }

    #[test]
    fn undeclared_legacy_bytes_fall_back_to_windows_1252_with_a_warning() {
        let (text, warnings) = decode(b"<p>caf\xe9 \x80</p>");
        assert_eq!(text, "<p>caf\u{e9} \u{20ac}</p>");
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn valid_utf8_wins_over_a_wrong_declaration() {
        let (text, warnings) = decode("<meta charset=latin1>é".as_bytes());
        assert!(text.ends_with('é'));
        assert!(warnings.is_empty());
    }

    #[test]
    fn utf16_is_decoded_with_and_without_bom() {
        let units: Vec<u8> = "<p>é</p>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode(&units).0, "<p>é</p>");
        let mut with_bom = vec![0xff, 0xfe];
        with_bom.extend(&units);
        assert_eq!(decode(&with_bom).0, "<p>é</p>");
    }

    #[test]
    fn iso_2022_jp_is_decoded_from_its_declaration() {
        let (text, _) = decode(b"<meta charset=iso-2022-jp>\x1b$B$\"\x1b(B");
        assert!(text.ends_with('\u{3042}'));
    }
}
