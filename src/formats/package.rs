// SPDX-License-Identifier: Apache-2.0

//! Reading parts out of an Open Packaging Conventions (ZIP) container.
//!
//! DOCX and XLSX share this layer so both formats apply the same limits to
//! what an archive *claims* and what it actually expands to.

use std::borrow::Cow;
use std::io::{self, Cursor, Read};

/// ZIP archive over an in-memory document.
pub(crate) type Package<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

/// Largest decompressed size accepted for a single part.
///
/// Deflate reaches ratios around 1000:1, so a 5 MB upload can expand to
/// several gigabytes. A worksheet of a million rows stays below this bound.
const MAX_PART_BYTES: u64 = 1 << 30;

/// Largest buffer reserved from the size an archive declares. The declared
/// size is attacker-controlled, so it is a hint and never trusted further.
const MAX_PREALLOCATION: u64 = 1 << 20;

/// Read one part, or `None` when the archive has no entry at `path`.
///
/// # Errors
///
/// Fails when the entry cannot be decompressed or expands past
/// [`MAX_PART_BYTES`].
pub(crate) fn read_part(archive: &mut Package<'_>, path: &str) -> io::Result<Option<Vec<u8>>> {
    read_part_bounded(archive, path, MAX_PART_BYTES)
}

fn read_part_bounded(
    archive: &mut Package<'_>,
    path: &str,
    max_bytes: u64,
) -> io::Result<Option<Vec<u8>>> {
    let entry = match archive.by_name(path) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(io::Error::other(e)),
    };
    let mut data = Vec::with_capacity(entry.size().min(MAX_PREALLOCATION) as usize);
    entry.take(max_bytes + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max_bytes {
        return Err(io::Error::other(format!(
            "part expands past the {max_bytes}-byte limit"
        )));
    }
    Ok(Some(data))
}

/// Path of the part that `target` names in a relationship of `source`.
///
/// A leading `/` starts at the package root; anything else is relative to the
/// folder of `source` and may climb out of it.
pub(crate) fn resolve_part_path(source: &str, target: &str) -> String {
    let folder = match source.rsplit_once('/') {
        Some((folder, _)) if !target.starts_with('/') => folder,
        _ => "",
    };
    let mut path: Vec<&str> = Vec::new();
    for segment in folder.split('/').chain(target.split('/')) {
        match segment {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            _ => path.push(segment),
        }
    }
    path.join("/")
}

/// Path of the relationships of `part`.
pub(crate) fn rels_path(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((folder, name)) => format!("{folder}/_rels/{name}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// Decode the bytes of an XML part.
///
/// OPC allows UTF-8 and UTF-16 (ECMA-376-2 §8.1.4), with or without a byte
/// order mark. Invalid sequences become U+FFFD rather than failing the part:
/// one bad byte must not cost the reader the whole document.
pub(crate) fn decode_xml(bytes: &[u8]) -> Cow<'_, str> {
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest),
        [0xFF, 0xFE, rest @ ..] => Cow::Owned(decode_utf16(rest, u16::from_le_bytes)),
        [0xFE, 0xFF, rest @ ..] => Cow::Owned(decode_utf16(rest, u16::from_be_bytes)),
        [b'<', 0, ..] => Cow::Owned(decode_utf16(bytes, u16::from_le_bytes)),
        [0, b'<', ..] => Cow::Owned(decode_utf16(bytes, u16::from_be_bytes)),
        _ => String::from_utf8_lossy(bytes),
    }
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = bytes.chunks_exact(2).map(|pair| unit([pair[0], pair[1]]));
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive_with(path: &str, content: &[u8]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn missing_part_is_not_an_error() {
        let data = archive_with("a.xml", b"<a/>");
        let mut archive = Package::new(Cursor::new(&data[..])).unwrap();
        assert!(read_part(&mut archive, "b.xml").unwrap().is_none());
    }

    #[test]
    fn part_past_the_limit_is_refused() {
        let data = archive_with("bomb.xml", &vec![b' '; 100_000]);
        assert!(data.len() < 1_000, "the fixture must compress well");
        let mut archive = Package::new(Cursor::new(&data[..])).unwrap();
        assert!(read_part_bounded(&mut archive, "bomb.xml", 99_999).is_err());
        let whole = read_part_bounded(&mut archive, "bomb.xml", 100_000).unwrap();
        assert_eq!(whole.unwrap().len(), 100_000);
    }

    #[test]
    fn forged_declared_size_does_not_drive_the_allocation() {
        // Declare 0xFFFFFFF0 decompressed bytes in both headers of a tiny
        // entry. Reserving that much up front aborts or stalls the process.
        let mut data = archive_with("a.xml", b"<a>hello</a>");
        let forged = 0xFFFF_FFF0_u32.to_le_bytes();
        data[22..26].copy_from_slice(&forged);
        let central = data
            .windows(4)
            .position(|w| w == b"PK\x01\x02")
            .expect("central directory");
        data[central + 24..central + 28].copy_from_slice(&forged);
        let mut archive = Package::new(Cursor::new(&data[..])).unwrap();
        // Accepted or refused, it must return without a huge reservation.
        if let Ok(Some(content)) = read_part(&mut archive, "a.xml") {
            assert!(content.capacity() <= 2 * MAX_PREALLOCATION as usize);
        }
    }

    #[test]
    fn relationship_targets_resolve_inside_the_package() {
        let from_document = |target| resolve_part_path("word/document.xml", target);
        assert_eq!(from_document("media/a.png"), "word/media/a.png");
        assert_eq!(from_document("/media/a.png"), "media/a.png");
        assert_eq!(from_document("../media/./a.png"), "media/a.png");
        assert_eq!(from_document("../../../a.png"), "a.png");
        assert_eq!(resolve_part_path("", "xl/workbook.xml"), "xl/workbook.xml");
        assert_eq!(
            rels_path("word/document.xml"),
            "word/_rels/document.xml.rels"
        );
        assert_eq!(rels_path("a.xml"), "_rels/a.xml.rels");
    }

    #[test]
    fn xml_decodes_from_every_opc_encoding() {
        let text = "<a>é</a>";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let with_bom = |bom: &[u8], body: &[u8]| [bom, body].concat();
        assert_eq!(decode_xml(text.as_bytes()), text);
        assert_eq!(
            decode_xml(&with_bom(b"\xEF\xBB\xBF", text.as_bytes())),
            text
        );
        assert_eq!(decode_xml(&with_bom(b"\xFF\xFE", &le)), text);
        assert_eq!(decode_xml(&with_bom(b"\xFE\xFF", &be)), text);
        assert_eq!(decode_xml(&le), text);
        assert_eq!(decode_xml(&be), text);
        assert_eq!(decode_xml(b"<a>\xE9</a>"), "<a>\u{FFFD}</a>");
    }
}
