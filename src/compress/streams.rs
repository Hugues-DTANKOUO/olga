//! Stores the same data in less room: what nobody sees, what is there twice,
//! what is loosely coded.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use lopdf::{Document, Object, ObjectId, Stream};

use super::document::MAX_STREAM_BYTES;

/// Remove what no reader shows: page thumbnails, and the private data that
/// programs keep for themselves.
pub(super) fn strip_private_data(document: &mut Document) {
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
pub(super) fn merge_duplicates(document: &mut Document) {
    // Merging the parts of two objects can make the objects the same.
    for _ in 0..4 {
        // Few streams have the same length, and only those are read.
        let mut lengths: HashMap<usize, usize> = HashMap::new();
        for stream in document.objects.values().filter_map(|o| o.as_stream().ok()) {
            *lengths.entry(stream.content.len()).or_default() += 1;
        }
        let mut first: HashMap<u64, Vec<ObjectId>> = HashMap::new();
        let mut copies: HashMap<ObjectId, ObjectId> = HashMap::new();
        for (&id, object) in &document.objects {
            let Object::Stream(stream) = object else {
                continue;
            };
            if lengths.get(&stream.content.len()) == Some(&1) {
                continue;
            }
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

/// Code again, as tightly as possible, the streams that hold data rather than
/// images, but for those that `is_left_out`.
pub(super) fn recompress(
    document: &mut Document,
    threads: usize,
    is_left_out: impl Fn(&ObjectId) -> bool,
) {
    let streams: Vec<(ObjectId, &Stream)> = streams(document)
        .filter(|(id, _)| !is_left_out(id))
        .collect();
    let smaller = in_parallel(&streams, threads, |(_, stream)| compressed_again(stream));
    let ids: Vec<ObjectId> = streams.iter().map(|(id, _)| *id).collect();
    for (id, stream) in ids.into_iter().zip(smaller) {
        if let Some(stream) = stream {
            document.objects.insert(id, Object::Stream(stream));
        }
    }
}

pub(super) fn streams(document: &Document) -> impl Iterator<Item = (ObjectId, &Stream)> {
    let objects = document.objects.iter();
    objects.filter_map(|(&id, object)| Some((id, object.as_stream().ok()?)))
}

/// The same data in fewer bytes. `None` when there is no such thing, and for
/// the codings made for images.
pub(super) fn compressed_again(stream: &Stream) -> Option<Stream> {
    let filters = stream.filters().unwrap_or_default();
    let is_flate = is_flate(stream);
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
    // A predictor prepares the data for compression: keep its output.
    let parameters = is_flate
        .then(|| plain.dict.remove(b"DecodeParms"))
        .flatten();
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
}

/// Whether zlib compression is all that was done to the data.
pub(super) fn is_flate(stream: &Stream) -> bool {
    matches!(stream.filters().as_deref(), Ok([b"FlateDecode"]))
}

/// Results of `work` for each item, in order, several computed at once.
pub(super) fn in_parallel<I: Sync, T: Send>(
    items: &[I],
    threads: usize,
    work: impl Fn(&I) -> T + Sync,
) -> Vec<T> {
    let threads = threads.min(items.len());
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let worker = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(i) else {
                return done;
            };
            done.push((i, work(item)));
        }
    };
    let mut done = thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        let results = workers.into_iter().flat_map(|worker| {
            worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        results.collect::<Vec<_>>()
    });
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use lopdf::dictionary;

    use super::*;

    #[test]
    fn only_streams_that_are_the_same_are_merged() {
        let mut document = Document::with_version("1.4");
        let mut stream = |value: u8, length: usize| {
            document.add_object(Stream::new(dictionary! {}, vec![value; length]))
        };
        let [first, copy, other, longer] =
            [(1, 50), (1, 50), (2, 50), (1, 51)].map(|(value, length)| stream(value, length));
        let user = document.add_object(vec![first.into(), copy.into(), other.into()]);
        merge_duplicates(&mut document);
        assert!(!document.has_object(copy));
        assert!(document.has_object(longer));
        let expected: Object = vec![first.into(), first.into(), other.into()].into();
        assert_eq!(document.get_object(user).unwrap(), &expected);
    }

    #[test]
    fn results_keep_the_order_of_the_items() {
        let items: Vec<usize> = (0..100).collect();
        for threads in [1, 3, 200] {
            let doubled = in_parallel(&items, threads, |item| item * 2);
            assert!(doubled.iter().enumerate().all(|(i, &d)| d == i * 2));
        }
    }
}
