//! Rewrites a document around its compressed images.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use lopdf::xref::XrefType;
use lopdf::{Document, LoadOptions, Object, ObjectId, SaveOptions, Stream};

use super::images::{ImageSettings, Replacement, recode_bits, reduce};
use super::placement::{Placement, placements};
use super::{CompressOptions, CompressedPdf, CompressionReport, ImageCounts, UnchangedReason};
use crate::error::{IdpError, IdpResult};

/// Largest stream that is decoded to be coded again.
const MAX_STREAM_BYTES: usize = 512 << 20;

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
    let bits = replacements(&document, threads, |_, stream| {
        recode_bits(&document, stream)
    });
    apply(&mut document, bits, &mut report.images);
    recompress_streams(&mut document, threads);

    let base_images = report.images;
    let mut best = save(&mut document.clone())?;
    let steps = options.level.steps();
    let placements = if steps.is_empty() {
        HashMap::new()
    } else {
        placements(&document).unwrap_or_default()
    };
    let referenced = images_used_as_images(&document);
    // The smallest form found so far for each image.
    let mut images = BTreeMap::new();
    for (i, settings) in steps.iter().enumerate() {
        let fits = |size: usize| options.target_size.is_none_or(|target| size <= target);
        if i > 0 && fits(best.len()) {
            break;
        }
        let lighter = reduced_images(&document, &placements, &referenced, settings, threads);
        let finer = keep_smallest(&mut images, lighter);
        if finer.is_empty() {
            continue;
        }
        let (saved, counts) = with_images(&document, &images, base_images)?;
        if saved.len() >= best.len() {
            continue;
        }
        best = saved;
        report.images = counts;
        // Now that it fits, use the room left: most pages can keep the detail
        // of the previous step.
        if let Some(target) = options.target_size
            && i > 0
            && best.len() <= target
        {
            restore_detail(&document, &mut images, finer, target - best.len());
            let (saved, counts) = with_images(&document, &images, base_images)?;
            if saved.len() <= target {
                best = saved;
                report.images = counts;
            }
        }
    }

    check(&best, &contents)?;
    let changed = report.images;
    report.images.kept =
        count_images(&document).saturating_sub(changed.layered + changed.reduced + changed.recoded);
    let reached = |size: usize| options.target_size.is_some_and(|target| size <= target);
    let helps_target = reached(best.len()) && !reached(data.len());
    if data.len().saturating_sub(best.len()) <= data.len() / NOT_WORTH_IT && !helps_target {
        report.images = ImageCounts {
            kept: count_images(&document),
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

fn damaged(message: impl ToString) -> IdpError {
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

/// Remove what no reader shows: page thumbnails, and the private data that
/// programs keep for themselves.
fn strip_private_data(document: &mut Document) {
    for object in document.objects.values_mut() {
        let dict = match object {
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &mut stream.dict,
            _ => continue,
        };
        dict.remove(b"PieceInfo");
        if dict.has_type(b"Page") {
            dict.remove(b"Thumb");
        }
    }
}

/// Keep one copy of the streams that are the same.
fn merge_duplicates(document: &mut Document) {
    // Merging the parts of two objects can make the objects the same.
    for _ in 0..4 {
        let mut first: HashMap<u64, Vec<ObjectId>> = HashMap::new();
        let mut copies: HashMap<ObjectId, ObjectId> = HashMap::new();
        for (&id, object) in &document.objects {
            let Object::Stream(stream) = object else {
                continue;
            };
            let mut hasher = DefaultHasher::new();
            stream.content.hash(&mut hasher);
            let same = first.entry(hasher.finish()).or_default();
            let original = same.iter().find(|other| {
                matches!(&document.objects[other], Object::Stream(other)
                    if other.dict == stream.dict && other.content == stream.content)
            });
            match original {
                Some(&original) => {
                    copies.insert(id, original);
                }
                None => same.push(id),
            }
        }
        // Optional content and tags tell the copies apart by their number.
        copies.retain(|id, _| {
            let Some(Object::Stream(stream)) = document.objects.get(id) else {
                return false;
            };
            !stream.dict.has(b"StructParent") && !stream.dict.has(b"StructParents")
        });
        if copies.is_empty() {
            return;
        }
        for object in document.objects.values_mut() {
            redirect(object, &copies);
        }
        for id in copies.keys() {
            document.objects.remove(id);
        }
    }
}

fn redirect(object: &mut Object, copies: &HashMap<ObjectId, ObjectId>) {
    let mut pending = vec![object];
    while let Some(object) = pending.pop() {
        match object {
            Object::Reference(id) => *id = copies.get(id).copied().unwrap_or(*id),
            Object::Array(items) => pending.extend(items),
            Object::Dictionary(dict) => pending.extend(dict.iter_mut().map(|(_, value)| value)),
            Object::Stream(stream) => {
                pending.extend(stream.dict.iter_mut().map(|(_, value)| value));
            }
            _ => {}
        }
    }
}

/// Compute a replacement for each stream, several at once.
fn replacements<T: Send>(
    document: &Document,
    threads: usize,
    replace: impl Fn(ObjectId, &Stream) -> Option<T> + Sync,
) -> BTreeMap<ObjectId, T> {
    let streams: Vec<(ObjectId, &Stream)> = document
        .objects
        .iter()
        .filter_map(|(&id, object)| Some((id, object.as_stream().ok()?)))
        .collect();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some(&(id, stream)) = streams.get(next.fetch_add(1, Ordering::Relaxed)) {
            done.extend(replace(id, stream).map(|replacement| (id, replacement)));
        }
        done
    };
    let threads = threads.min(streams.len());
    if threads <= 1 {
        return work().into_iter().collect();
    }
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        workers
            .into_iter()
            .flat_map(|worker| match worker.join() {
                Ok(done) => done,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    })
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

fn reduced_images(
    document: &Document,
    placements: &HashMap<ObjectId, Placement>,
    used_as_images: &HashSet<ObjectId>,
    settings: &ImageSettings,
    threads: usize,
) -> BTreeMap<ObjectId, Replacement> {
    replacements(document, threads, |id, stream| {
        if !is_image(stream) {
            return None;
        }
        let placement = *placements.get(&id)?;
        let can_layer = !used_as_images.contains(&id)
            && !stream.dict.has(b"SMask")
            && !stream.dict.has(b"Mask")
            && !stream.dict.has(b"Alternates");
        reduce(document, stream, placement, can_layer, settings)
    })
}

/// Bytes an image takes as it stands, and once replaced.
fn image_size(document: &Document, id: ObjectId, replacement: Option<&Replacement>) -> usize {
    let original = || match document.objects.get(&id) {
        Some(Object::Stream(stream)) => stream.content.len(),
        _ => 0,
    };
    replacement.map_or_else(original, Replacement::size)
}

/// Take the replacements that are smaller than the ones in `images`, and
/// return what they replace: `None` stands for the original image.
fn keep_smallest(
    images: &mut BTreeMap<ObjectId, Replacement>,
    lighter: BTreeMap<ObjectId, Replacement>,
) -> BTreeMap<ObjectId, Option<Replacement>> {
    let mut finer = BTreeMap::new();
    for (id, replacement) in lighter {
        let size = replacement.size();
        if images.get(&id).is_none_or(|image| size < image.size()) {
            finer.insert(id, images.insert(id, replacement));
        }
    }
    finer
}

/// Give images their finer form back, as long as `room` allows. Those that
/// ask for the least go first, so that as many as possible do.
fn restore_detail(
    document: &Document,
    images: &mut BTreeMap<ObjectId, Replacement>,
    finer: BTreeMap<ObjectId, Option<Replacement>>,
    mut room: usize,
) {
    let mut finer: Vec<_> = finer
        .into_iter()
        .map(|(id, image)| {
            let lighter = image_size(document, id, images.get(&id));
            let cost = image_size(document, id, image.as_ref()).saturating_sub(lighter);
            (cost, id, image)
        })
        .collect();
    finer.sort_by_key(|(cost, id, _)| (*cost, *id));
    for (cost, id, image) in finer {
        let Some(left) = room.checked_sub(cost) else {
            break;
        };
        room = left;
        match image {
            Some(image) => images.insert(id, image),
            None => images.remove(&id),
        };
    }
}

/// The document with some of its images replaced.
fn with_images(
    document: &Document,
    images: &BTreeMap<ObjectId, Replacement>,
    mut counts: ImageCounts,
) -> IdpResult<(Vec<u8>, ImageCounts)> {
    let mut document = document.clone();
    apply(&mut document, images.clone(), &mut counts);
    Ok((save(&mut document)?, counts))
}

fn apply(
    document: &mut Document,
    replacements: BTreeMap<ObjectId, Replacement>,
    counts: &mut ImageCounts,
) {
    for (id, replacement) in replacements {
        let stream = match replacement {
            Replacement::Lossless(stream) => {
                counts.recoded += 1;
                stream
            }
            Replacement::Photo(stream) => {
                counts.reduced += 1;
                stream
            }
            Replacement::Layered(page) => {
                counts.layered += 1;
                let Some(Object::Stream(image)) = document.objects.get(&id) else {
                    continue;
                };
                let image = image.dict.clone();
                page.into_form(document, &image)
            }
        };
        document.objects.insert(id, Object::Stream(stream));
    }
}

/// Compress again, as tightly as possible, the streams that hold data rather
/// than images.
fn recompress_streams(document: &mut Document, threads: usize) {
    let smaller = replacements(document, threads, |_, stream| {
        let filters = stream.filters().unwrap_or_default();
        let is_flate = matches!(filters[..], [b"FlateDecode"]);
        let is_text = filters
            .iter()
            .all(|filter| matches!(*filter, b"LZWDecode" | b"ASCII85Decode" | b"ASCIIHexDecode"));
        if !is_flate && !is_text {
            return None;
        }
        // Metadata stays readable without a PDF reader, as it is meant to.
        if filters.is_empty() && stream.dict.has_type(b"Metadata") {
            return None;
        }
        let mut plain = stream.clone();
        let parameters = if is_flate {
            // A predictor prepares the data for compression: keep its output.
            plain.dict.remove(b"DecodeParms")
        } else {
            None
        };
        let content = plain.get_plain_content_with_limit(MAX_STREAM_BYTES).ok()?;
        plain.set_plain_content(content);
        plain.compress().ok()?;
        if let Some(parameters) = parameters {
            if !plain.dict.has(b"Filter") {
                return None;
            }
            plain.dict.set("DecodeParms", parameters);
        }
        (plain.content.len() < stream.content.len()).then_some(plain)
    });
    for (id, stream) in smaller {
        document.objects.insert(id, Object::Stream(stream));
    }
}

fn save(document: &mut Document) -> IdpResult<Vec<u8>> {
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
    let mut out = Vec::new();
    document
        .save_with_options(&mut out, options)
        .map_err(damaged)?;
    Ok(out)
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
