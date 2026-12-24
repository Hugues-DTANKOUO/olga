//! Rewrites a document around its compressed images.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use lopdf::{Document, LoadOptions, Object, ObjectId, Stream};

use super::fit::fit;
use super::images::{Candidate, describe, recode_bits};
use super::placement::placements;
use super::replacement::{Replacement, replace};
use super::save::save;
use super::streams::{in_parallel, merge_duplicates, recompress, streams, strip_private_data};
use super::{CompressOptions, CompressedPdf, CompressionReport, ImageCounts, UnchangedReason};
use crate::error::{IdpError, IdpResult};

/// Largest stream that is decoded to be coded again.
pub(super) const MAX_STREAM_BYTES: usize = 512 << 20;

/// A document that shrinks by less than this fraction of itself is left alone:
/// a file that keeps its bytes keeps its hash, its backups and its caches.
const NOT_WORTH_IT: usize = 100;

pub(super) fn compress(data: &[u8], options: &CompressOptions) -> IdpResult<CompressedPdf> {
    let mut document = load(data)?;
    let mut report = CompressionReport {
        original_size: data.len(),
        compressed_size: data.len(),
        pages: document.page_iter().count(),
        images: ImageCounts::default(),
        target_met: options.target_size.map(|target| data.len() <= target),
        unchanged: None,
    };
    if is_signed(&document) {
        report.unchanged = Some(UnchangedReason::Signed);
        return Ok(CompressedPdf {
            data: data.to_vec(),
            report,
        });
    }

    let threads = options.threads.get();
    let contents = page_contents(&document);

    strip_private_data(&mut document);
    merge_duplicates(&mut document);
    document.prune_objects();
    let counts = &mut report.images;
    recode_bitmaps(&mut document, threads, counts);
    let steps = options.level.steps();
    let candidates = match steps {
        [] => Vec::new(),
        _ => candidates(&document),
    };
    // The images that are about to be replaced need not be compressed first.
    let ids: HashSet<ObjectId> = candidates.iter().map(|(id, _)| *id).collect();
    recompress(&mut document, threads, |id| ids.contains(id));
    let images = count_images(&document);
    let target = options.target_size;
    for (id, replacement) in fit(&mut document, candidates, steps, target, threads)? {
        *match &replacement {
            Replacement::Lossless(_) => &mut counts.recoded,
            Replacement::Photo(_) => &mut counts.reduced,
            Replacement::Layered(_) => &mut counts.layered,
        } += 1;
        replace(&mut document, id, replacement);
    }
    let best = save(&mut document)?;
    drop(document);

    check(&best, &contents)?;
    let changed = report.images;
    report.images.kept = images.saturating_sub(changed.layered + changed.reduced + changed.recoded);
    let reached = |size: usize| options.target_size.is_some_and(|target| size <= target);
    let helps_target = reached(best.len()) && !reached(data.len());
    if data.len().saturating_sub(best.len()) <= data.len() / NOT_WORTH_IT && !helps_target {
        report.images = ImageCounts {
            kept: images,
            ..ImageCounts::default()
        };
        report.unchanged = Some(UnchangedReason::AlreadyCompact);
        return Ok(CompressedPdf {
            data: data.to_vec(),
            report,
        });
    }
    report.compressed_size = best.len();
    report.target_met = options.target_size.map(|target| best.len() <= target);
    Ok(CompressedPdf { data: best, report })
}

pub(super) fn damaged(message: impl ToString) -> IdpError {
    IdpError::Decode {
        context: "PDF compression".to_string(),
        message: message.to_string(),
    }
}

/// Read a document, making sure that all of it was understood.
fn load(data: &[u8]) -> IdpResult<Document> {
    let header = &data[..data.len().min(1024)];
    if !header.windows(5).any(|bytes| bytes == b"%PDF-") {
        return Err(IdpError::UnsupportedFormat("Not a PDF".to_string()));
    }
    let options = LoadOptions::with_max_decompressed_size(MAX_STREAM_BYTES);
    let document = Document::load_mem_with_options(data, options).map_err(|error| match error {
        lopdf::Error::InvalidPassword => IdpError::EncryptedDocument,
        error => damaged(error),
    })?;
    if document.is_encrypted() || document.was_encrypted() {
        return Err(IdpError::EncryptedDocument);
    }
    if document.page_iter().next().is_none() {
        return Err(damaged("No page found"));
    }
    // An object listed by the file but not loaded would silently disappear.
    let missing = references(&document)
        .filter(|id| !document.has_object(*id))
        .find(|id| {
            let entry = document.reference_table.get(id.0);
            entry.is_some_and(|entry| entry.is_normal() || entry.is_compressed())
        });
    if let Some((number, _)) = missing {
        return Err(damaged(format!("Object {number} cannot be read")));
    }
    // Room for the objects that compression adds.
    if document.max_id > u32::MAX / 2 {
        return Err(damaged("Object numbers are out of range"));
    }
    Ok(document)
}

/// Every reference held by an object of the document.
fn references(document: &Document) -> impl Iterator<Item = ObjectId> {
    let mut found = Vec::new();
    for object in document.objects.values() {
        visit(object, &mut |object| {
            if let Object::Reference(id) = object {
                found.push(*id);
            }
        });
    }
    found.into_iter()
}

/// Call `action` on an object and all it contains, without following
/// references.
fn visit(object: &Object, action: &mut impl FnMut(&Object)) {
    let mut pending = vec![object];
    while let Some(object) = pending.pop() {
        action(object);
        match object {
            Object::Array(items) => pending.extend(items),
            Object::Dictionary(dict) => pending.extend(dict.iter().map(|(_, value)| value)),
            Object::Stream(stream) => pending.extend(stream.dict.iter().map(|(_, value)| value)),
            _ => {}
        }
    }
}

/// A signature covers ranges of bytes of the file.
fn is_signed(document: &Document) -> bool {
    let mut signed = false;
    for object in document.objects.values() {
        visit(object, &mut |object| {
            if let Object::Dictionary(dict) = object {
                signed |= dict.has(b"ByteRange") && dict.has(b"Contents");
            }
        });
    }
    signed
}

/// What the pages paint, to check that it did not change.
fn page_contents(document: &Document) -> Vec<u64> {
    document
        .page_iter()
        .map(|page| {
            let mut hasher = DefaultHasher::new();
            for id in document.get_page_contents(page) {
                if let Ok(stream) = document.get_object(id).and_then(Object::as_stream) {
                    match stream.get_plain_content_with_limit(MAX_STREAM_BYTES) {
                        Ok(content) => content.hash(&mut hasher),
                        Err(_) => stream.content.hash(&mut hasher),
                    }
                }
            }
            hasher.finish()
        })
        .collect()
}

/// Read the compressed document back.
fn check(data: &[u8], contents: &[u64]) -> IdpResult<()> {
    let document = load(data)?;
    if page_contents(&document) != contents {
        return Err(damaged("The document cannot be rewritten faithfully"));
    }
    Ok(())
}

fn is_image(stream: &Stream) -> bool {
    matches!(
        stream.dict.get(b"Subtype").and_then(Object::as_name),
        Ok(b"Image")
    )
}

fn count_images(document: &Document) -> usize {
    let streams = document.objects.values().filter_map(|o| o.as_stream().ok());
    streams.filter(|stream| is_image(stream)).count()
}

/// Code the one-bit images as tightly as they can be.
fn recode_bitmaps(document: &mut Document, threads: usize, counts: &mut ImageCounts) {
    let images: Vec<(ObjectId, &Stream)> = streams(document).collect();
    let recoded = in_parallel(&images, threads, |(_, image)| recode_bits(document, image));
    let ids: Vec<ObjectId> = images.iter().map(|(id, _)| *id).collect();
    for (id, replacement) in ids.into_iter().zip(recoded) {
        if let Some(replacement) = replacement {
            replace(document, id, replacement);
            counts.recoded += 1;
        }
    }
}

/// The images that could be stored with less detail.
fn candidates(document: &Document) -> Vec<(ObjectId, Candidate)> {
    let images: Vec<(ObjectId, &Stream)> = streams(document)
        .filter(|(_, stream)| describe(document, stream).is_some())
        .collect();
    if images.is_empty() {
        return Vec::new();
    }
    let placements = placements(document).unwrap_or_default();
    let used_as_images = images_used_as_images(document);
    let candidate = |(id, stream): (ObjectId, &Stream)| {
        let placement = *placements.get(&id)?;
        let can_layer = !used_as_images.contains(&id)
            && !stream.dict.has(b"SMask")
            && !stream.dict.has(b"Mask")
            && !stream.dict.has(b"Alternates");
        let candidate = Candidate::new(document, stream, placement, can_layer)?;
        Some((id, candidate))
    };
    images.into_iter().filter_map(candidate).collect()
}

/// Images that something else than a page refers to, such as the
/// transparency mask of another image. They cannot become a form.
fn images_used_as_images(document: &Document) -> HashSet<ObjectId> {
    let mut found = HashSet::new();
    for object in document.objects.values() {
        visit(object, &mut |object| {
            let dict = match object {
                Object::Dictionary(dict) => dict,
                Object::Stream(stream) => &stream.dict,
                _ => return,
            };
            for key in [&b"SMask"[..], b"Mask", b"Image", b"I", b"RI", b"IX"] {
                found.extend(dict.get(key).and_then(Object::as_reference));
            }
        });
    }
    found
}
