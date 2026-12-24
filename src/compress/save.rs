//! Writes documents, or only counts the bytes they would take.

use std::io::{self, Write};

use lopdf::xref::XrefType;
use lopdf::{Document, Object, ObjectId, SaveOptions};

use super::document::{MAX_STREAM_BYTES, damaged};
use super::replacement::{Replacement, replace};
use crate::error::IdpResult;

pub(super) fn save(document: &mut Document) -> IdpResult<Vec<u8>> {
    let mut out = Vec::new();
    write(document, &mut out)?;
    Ok(out)
}

/// Size of the document once some of its images are replaced. The document is
/// left as it was.
///
/// The largest streams are never copied, so that trying costs little.
pub(super) fn size_with<'a>(
    document: &mut Document,
    replacements: impl Iterator<Item = (ObjectId, &'a Replacement)>,
) -> IdpResult<usize> {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let last = document.max_id;
    let replaced: Vec<(ObjectId, Object)> = replacements
        .filter_map(|(id, new)| Some((id, replace(document, id, new.clone())?)))
        .collect();
    let mut size = Count(0);
    let result = write(document, &mut size);
    if document.max_id > last {
        document.objects.split_off(&(last + 1, 0));
        document.max_id = last;
    }
    document.objects.extend(replaced);
    result.map(|()| size.0)
}

fn write(document: &mut Document, out: &mut impl Write) -> IdpResult<()> {
    // The first archival format predates object and cross-reference streams.
    let modern = !is_archival_1(document);
    if !modern {
        document.reference_table.cross_reference_type = XrefType::CrossReferenceTable;
        for key in ["Type", "W", "Index", "Filter", "DecodeParms", "Length"] {
            document.trailer.remove(key.as_bytes());
        }
    }
    let options = SaveOptions::builder()
        .use_object_streams(modern)
        .use_xref_streams(modern)
        .compression_level(9)
        .build();
    document.save_with_options(out, options).map_err(damaged)
}

fn is_archival_1(document: &Document) -> bool {
    let metadata = document
        .catalog()
        .and_then(|catalog| catalog.get_deref(b"Metadata", document))
        .and_then(Object::as_stream)
        .and_then(|stream| stream.get_plain_content_with_limit(MAX_STREAM_BYTES));
    metadata.is_ok_and(|metadata| {
        let metadata = String::from_utf8_lossy(&metadata);
        ["pdfaid:part>1", "pdfaid:part=\"1\"", "pdfaid:part='1'"]
            .iter()
            .any(|mark| metadata.contains(mark))
    })
}

#[cfg(test)]
mod tests {
    use lopdf::{Stream, dictionary};

    use super::*;

    #[test]
    fn a_size_is_exact_and_changes_nothing() {
        for part in ["2", "1"] {
            let mut document = Document::with_version("1.4");
            let mut stream = |bytes: usize| {
                let dict = dictionary! { "Subtype" => "Image", "Width" => 3 };
                document.add_object(Stream::new(dict, vec![7; bytes]))
            };
            let (first, second) = (stream(120_000), stream(500));
            let metadata = format!("<pdfaid:part>{part}</pdfaid:part>").into_bytes();
            let metadata = document.add_object(Stream::new(dictionary! {}, metadata));
            let catalog = dictionary! { "Metadata" => metadata, "Kept" => second };
            let catalog = document.add_object(catalog);
            document.trailer.set("Root", catalog);

            let untouched = save(&mut document.clone()).unwrap();
            let smaller = Stream::new(dictionary! { "Subtype" => "Image" }, vec![1; 90]);
            let smaller = Replacement::Photo(smaller);
            let size = size_with(&mut document, [(first, &smaller)].into_iter()).unwrap();
            assert!(save(&mut document.clone()).unwrap() == untouched);

            replace(&mut document, first, smaller);
            assert_eq!(size, save(&mut document).unwrap().len());
            assert!(size + 119_000 < untouched.len());
        }
    }
}
