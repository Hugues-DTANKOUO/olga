#![cfg(feature = "compress")]

use std::num::NonZeroUsize;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use olga::compress::{
    CompressOptions, CompressedPdf, CompressionLevel, UnchangedReason, compress_pdf,
};
use olga::error::{IdpError, IdpResult};

const PAGE: (f64, f64) = (420.0, 595.0);

/// A document under construction, with one content stream per page.
struct Builder {
    document: Document,
    pages: Vec<Object>,
    tree: ObjectId,
}

impl Builder {
    fn new() -> Self {
        let mut document = Document::with_version("1.4");
        let tree = document.new_object_id();
        Self {
            document,
            pages: Vec::new(),
            tree,
        }
    }

    fn page(&mut self, content: &str, xobjects: &[(&str, ObjectId)]) -> ObjectId {
        let content = Stream::new(Dictionary::new(), content.as_bytes().to_vec());
        let content = self.document.add_object(content);
        let mut objects = Dictionary::new();
        for (name, id) in xobjects {
            objects.set(*name, *id);
        }
        let page = self.document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => self.tree,
            "MediaBox" => vec![0.into(), 0.into(), PAGE.0.into(), PAGE.1.into()],
            "Contents" => content,
            "Resources" => dictionary! { "XObject" => objects },
        });
        self.pages.push(page.into());
        page
    }

    fn image(&mut self, width: usize, height: usize, samples: Vec<u8>) -> ObjectId {
        let gray = samples.len() == width * height;
        let mut stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width as i64,
                "Height" => height as i64,
                "BitsPerComponent" => 8,
                "ColorSpace" => if gray { "DeviceGray" } else { "DeviceRGB" },
            },
            samples,
        );
        stream.compress().unwrap();
        self.document.add_object(stream)
    }

    fn finish(mut self, catalog: Dictionary) -> Vec<u8> {
        let count = self.pages.len() as i64;
        self.document.objects.insert(
            self.tree,
            dictionary! { "Type" => "Pages", "Kids" => self.pages, "Count" => count }.into(),
        );
        let mut root = dictionary! { "Type" => "Catalog", "Pages" => self.tree };
        root.extend(&catalog);
        let root = self.document.add_object(root);
        self.document.trailer.set("Root", root);
        let mut out = Vec::new();
        self.document.save_to(&mut out).unwrap();
        out
    }
}

/// Deterministic noise, so that images weigh what scans weigh.
fn noise(i: usize) -> i32 {
    let mut z = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((z ^ z >> 27) % 9) as i32 - 4
}

/// A page of strokes as a scanner sees it, 160 dpi on A5.
const SCAN: (usize, usize) = (933, 1322);

fn scan() -> Vec<u8> {
    let (width, height) = SCAN;
    let mut samples = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let in_text = (90..840).contains(&x) && (90..1230).contains(&y) && y % 44 < 22;
            let ink = in_text && (x / 4 + (y % 44) / 6 + y / 44) % 5 < 2;
            let color = if ink { [40, 44, 70] } else { [246, 245, 238] };
            for (channel, value) in color.into_iter().enumerate() {
                samples.push((value + noise((y * width + x) * 3 + channel)) as u8);
            }
        }
    }
    samples
}

fn scanned_document(pages: usize) -> Vec<u8> {
    let mut builder = Builder::new();
    let image = builder.image(SCAN.0, SCAN.1, scan());
    for page in 0..pages {
        builder.page(
            &format!("q {} 0 0 {} 0 0 cm /Scan Do Q % {page}", PAGE.0, PAGE.1),
            &[("Scan", image)],
        );
    }
    builder.finish(Dictionary::new())
}

/// Colours that never repeat, at frequencies no layer can follow.
fn photograph(width: usize, height: usize) -> Vec<u8> {
    (0..width * height * 3)
        .map(|i| {
            let (x, y) = ((i / 3 % width) as f64, (i / 3 / width) as f64);
            let wave = (x / 5.0).sin() * (y / 7.0).cos() + ((x + y) / 23.0).sin();
            (128.0 + 50.0 * wave) as u8 + (noise(i) + 4) as u8 + (i % 3) as u8 * 6
        })
        .collect()
}

fn compress(data: &[u8], level: CompressionLevel) -> CompressedPdf {
    compress_pdf(data, &CompressOptions::new(level)).unwrap()
}

fn streams(data: &[u8]) -> Vec<Stream> {
    let document = Document::load_mem(data).unwrap();
    let streams = document.objects.values().filter_map(|o| o.as_stream().ok());
    streams.cloned().collect()
}

fn images(data: &[u8]) -> Vec<Dictionary> {
    let is_image = |stream: &Stream| {
        matches!(
            stream.dict.get(b"Subtype").and_then(Object::as_name),
            Ok(b"Image")
        )
    };
    let images = streams(data).into_iter().filter(is_image);
    images.map(|stream| stream.dict).collect()
}

fn width(image: &Dictionary) -> i64 {
    image.get(b"Width").unwrap().as_i64().unwrap()
}

/// Paint the pages of a document at 72 dpi, with a renderer that shares no
/// code with Olga.
fn paint(data: &[u8]) -> Vec<Vec<u8>> {
    let pdf = Pdf::new(data.to_vec()).unwrap();
    let cache = RenderCache::new();
    let pages = pdf.pages().iter().map(|page| {
        let pixels = render(
            page,
            &cache,
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &PixmapSettings {
                bg_color: WHITE,
                ..PixmapSettings::default()
            },
        );
        pixels.data_as_u8_slice().to_vec()
    });
    pages.collect()
}

/// Largest difference between the pages of two documents: root mean square
/// over a page, out of 255.
fn difference(before: &[u8], after: &[u8]) -> f64 {
    let (before, after) = (paint(before), paint(after));
    assert_eq!(before.len(), after.len());
    let pages = before.iter().zip(&after).map(|(before, after)| {
        assert_eq!(before.len(), after.len());
        let squares = before.iter().zip(after).map(|(&a, &b)| {
            let difference = f64::from(a) - f64::from(b);
            difference * difference
        });
        (squares.sum::<f64>() / before.len() as f64).sqrt()
    });
    pages.fold(0.0, f64::max)
}

#[test]
fn a_scanned_page_becomes_ink_on_paper() {
    let data = scanned_document(2);
    let result = compress(&data, CompressionLevel::Balanced);
    assert_eq!(result.report.images.layered, 1);
    assert_eq!(result.report.pages, 2);
    assert_eq!(result.report.compressed_size, result.data.len());
    assert!(result.data.len() * 20 < data.len(), "{:?}", result.report);

    let difference = difference(&data, &result.data);
    assert!(difference < 5.0, "{difference}");

    // The ink keeps the resolution of the scan.
    let ink = images(&result.data)
        .into_iter()
        .find(|image| image.has(b"ImageMask"))
        .unwrap();
    assert_eq!(width(&ink), SCAN.0 as i64);

    // The pages still paint the same thing under the same name.
    let document = Document::load_mem(&result.data).unwrap();
    for (page, id) in document.get_pages() {
        let content = document.get_page_content(id);
        let content = String::from_utf8(content).unwrap();
        assert!(
            content.contains(&format!("/Scan Do Q % {}", page - 1)),
            "{content}"
        );
    }
}

#[test]
fn the_result_does_not_depend_on_threads() {
    let data = scanned_document(1);
    let with = |threads| {
        let options = CompressOptions::default().with_threads(NonZeroUsize::new(threads).unwrap());
        compress_pdf(&data, &options).unwrap()
    };
    let (one, four) = (with(1), with(4));
    assert!(one.data == four.data);
    assert_eq!(one.report, four.report);
}

#[test]
fn compressing_twice_changes_nothing() {
    let once = compress(&scanned_document(1), CompressionLevel::Balanced);
    let twice = compress(&once.data, CompressionLevel::Balanced);
    assert_eq!(
        twice.report.unchanged,
        Some(UnchangedReason::AlreadyCompact)
    );
    assert!(twice.data == once.data);
}

#[test]
fn photographs_get_the_resolution_of_their_largest_use() {
    let mut builder = Builder::new();
    let large = builder.image(1200, 900, photograph(1200, 900));
    let small = builder.image(300, 225, photograph(300, 225));
    // 4 inches wide then 2: 300 dpi where it matters. The other has 75 dpi.
    builder.page(
        "q 144 0 0 108 50 50 cm /A Do Q q 288 0 0 216 50 300 cm /A Do Q \
         q 288 0 0 216 50 550 cm /B Do Q",
        &[("A", large), ("B", small)],
    );
    let data = builder.finish(Dictionary::new());
    let result = compress(&data, CompressionLevel::Balanced);
    let mut widths: Vec<i64> = images(&result.data).iter().map(width).collect();
    widths.sort_unstable();
    assert_eq!(widths, [300, 800]);
    let difference = difference(&data, &result.data);
    assert!(difference < 5.0, "{difference}");
    assert_eq!(result.report.images.layered, 0);
}

#[test]
fn images_that_no_page_paints_are_left_alone() {
    let mut builder = Builder::new();
    let image = builder.image(1200, 900, photograph(1200, 900));
    builder.page("q Q", &[("Unused", image)]);
    let result = compress(&builder.finish(Dictionary::new()), CompressionLevel::Small);
    assert_eq!(
        images(&result.data).iter().map(width).collect::<Vec<_>>(),
        [1200]
    );
    assert_eq!(result.report.images.reduced, 0);
}

#[test]
fn a_transparency_mask_stays_an_image() {
    let mut builder = Builder::new();
    let gray: Vec<u8> = scan().chunks_exact(3).map(|p| p[0]).collect();
    let mask = builder.image(SCAN.0, SCAN.1, gray);
    let image = builder.image(SCAN.0, SCAN.1, photograph(SCAN.0, SCAN.1));
    let stream = builder.document.get_object_mut(image).unwrap();
    stream.as_stream_mut().unwrap().dict.set("SMask", mask);
    builder.page(
        &format!("q {} 0 0 {} 0 0 cm /A Do /M Do Q", PAGE.0, PAGE.1),
        &[("A", image), ("M", mask)],
    );
    let result = compress(&builder.finish(Dictionary::new()), CompressionLevel::Small);
    assert_eq!(result.report.images.layered, 0);
    let document = Document::load_mem(&result.data).unwrap();
    let image = images(&result.data)
        .into_iter()
        .find(|image| image.has(b"SMask"))
        .unwrap();
    let mask = image.get_deref(b"SMask", &document).unwrap();
    let subtype = mask.as_stream().unwrap().dict.get(b"Subtype").unwrap();
    assert_eq!(subtype.as_name().unwrap(), b"Image");
}

#[test]
fn lossless_changes_no_pixel() {
    let samples = photograph(600, 400);
    let mut builder = Builder::new();
    let photo = builder.image(600, 400, samples.clone());
    let bits: Vec<u8> = (0..125 * 1000)
        .map(|i| if i / 125 % 9 < 4 { 0x3C } else { 0xFF })
        .collect();
    let drawing = builder.document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 1000, "Height" => 1000,
            "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
        },
        bits,
    ));
    builder.page(
        "q 60 0 0 40 0 0 cm /A Do Q q 500 0 0 500 0 0 cm /B Do Q",
        &[("A", photo), ("B", drawing)],
    );
    let result = compress(
        &builder.finish(Dictionary::new()),
        CompressionLevel::Lossless,
    );
    assert_eq!(result.report.images.recoded, 1);
    assert_eq!(result.report.images.kept, 1);
    let kept = streams(&result.data)
        .into_iter()
        .find(|s| {
            s.dict
                .get(b"Width")
                .is_ok_and(|w| w.as_i64().ok() == Some(600))
        })
        .unwrap();
    assert!(kept.get_plain_content().unwrap() == samples);
}

#[test]
fn invisible_data_and_copies_are_dropped() {
    let mut builder = Builder::new();
    let samples = photograph(200, 200);
    let first = builder.image(200, 200, samples.clone());
    let second = builder.image(200, 200, samples);
    let thumbnail = builder.image(64, 64, photograph(64, 64));
    let page = builder.page(
        "q 200 0 0 200 0 0 cm /A Do Q q 200 0 0 200 200 0 cm /B Do Q",
        &[("A", first), ("B", second)],
    );
    let page = builder.document.get_dictionary_mut(page).unwrap();
    page.set("Thumb", thumbnail);
    page.set(
        "PieceInfo",
        dictionary! { "Editor" => dictionary! { "Private" => 1 } },
    );
    let result = compress(
        &builder.finish(Dictionary::new()),
        CompressionLevel::Lossless,
    );
    assert_eq!(images(&result.data).len(), 1);
    let document = Document::load_mem(&result.data).unwrap();
    let page = document.get_dictionary(document.get_pages()[&1]).unwrap();
    assert!(!page.has(b"Thumb") && !page.has(b"PieceInfo"));
}

#[test]
fn detail_is_lowered_only_as_far_as_the_target_asks() {
    let data = scanned_document(1);
    let sizes: Vec<usize> = [CompressionLevel::Balanced, CompressionLevel::Small]
        .map(|level| compress(&data, level).data.len())
        .to_vec();
    let with = |target| compress_pdf(&data, &CompressOptions::default().with_target_size(target));

    let easy = with(sizes[0] + 1).unwrap();
    assert_eq!(
        (easy.data.len(), easy.report.target_met),
        (sizes[0], Some(true))
    );
    let harder = with(sizes[0] - 1).unwrap();
    assert!(harder.data.len() < sizes[0]);
    assert_eq!(harder.report.target_met, Some(true));
    let impossible = with(500).unwrap();
    assert_eq!(impossible.report.target_met, Some(false));
    assert!(impossible.data.len() <= sizes[1]);
}

#[test]
fn only_as_many_images_as_needed_lose_detail() {
    let mut builder = Builder::new();
    for page in 0..4 {
        let (width, height) = (400 + page * 8, 500);
        let image = builder.image(width, height, photograph(width, height));
        builder.page("q 108 0 0 135 50 50 cm /Photo Do Q", &[("Photo", image)]);
    }
    let data = builder.finish(Dictionary::new());
    let full = compress(&data, CompressionLevel::Balanced);
    let widths = |data: &[u8]| images(data).iter().map(width).collect::<Vec<_>>();

    let target = full.data.len() * 9 / 10;
    let options = CompressOptions::default().with_target_size(target);
    let fitted = compress_pdf(&data, &options).unwrap();
    assert_eq!(fitted.report.target_met, Some(true));
    let same = widths(&fitted.data)
        .iter()
        .filter(|width| widths(&full.data).contains(width))
        .count();
    assert!((1..4).contains(&same), "{same}");
}

#[test]
fn signed_documents_are_returned_as_they_came() {
    let mut builder = Builder::new();
    let image = builder.image(SCAN.0, SCAN.1, scan());
    builder.page("q 420 0 0 595 0 0 cm /Scan Do Q", &[("Scan", image)]);
    let signature = builder.document.add_object(dictionary! {
        "Type" => "Sig",
        "ByteRange" => vec![0.into(), 10.into(), 20.into(), 30.into()],
        "Contents" => Object::string_literal("signature"),
    });
    let data = builder.finish(dictionary! {
        "AcroForm" => dictionary! { "Fields" => vec![signature.into()] },
    });
    let result = compress(&data, CompressionLevel::Small);
    assert_eq!(result.report.unchanged, Some(UnchangedReason::Signed));
    assert!(result.data == data);
}

#[test]
fn an_archival_document_keeps_a_structure_its_format_allows() {
    let mut builder = Builder::new();
    let image = builder.image(SCAN.0, SCAN.1, scan());
    builder.page("q 420 0 0 595 0 0 cm /Scan Do Q", &[("Scan", image)]);
    let metadata = b"<rdf:Description pdfaid:part=\"1\" pdfaid:conformance=\"B\"/>";
    let metadata = Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        metadata.to_vec(),
    );
    let metadata = builder.document.add_object(metadata);
    let data = builder.finish(dictionary! { "Metadata" => metadata });
    let result = compress(&data, CompressionLevel::Balanced);
    assert_eq!(result.report.images.layered, 1);
    let contains = |mark: &[u8]| result.data.windows(mark.len()).any(|w| w == mark);
    assert!(!contains(b"/ObjStm") && !contains(b"/XRef"));
    assert!(contains(b"pdfaid:part"), "metadata stays readable as text");
}

#[test]
fn what_cannot_be_rewritten_safely_is_refused() {
    let try_compress = |data: &[u8]| -> IdpResult<CompressedPdf> {
        compress_pdf(data, &CompressOptions::default())
    };
    assert!(matches!(
        try_compress(b""),
        Err(IdpError::UnsupportedFormat(_))
    ));
    assert!(matches!(
        try_compress(b"PK\x03\x04 a zip"),
        Err(IdpError::UnsupportedFormat(_))
    ));
    assert!(matches!(
        try_compress(b"%PDF-1.7\nnothing"),
        Err(IdpError::Decode { .. })
    ));

    // An object the file lists but does not hold.
    let mut builder = Builder::new();
    let image = builder.image(200, 200, photograph(200, 200));
    builder.page("q 200 0 0 200 0 0 cm /A Do Q", &[("A", image)]);
    let mut data = builder.finish(Dictionary::new());
    let mark = format!("{} 0 obj", image.0).into_bytes();
    let at = data.windows(mark.len()).position(|w| w == mark).unwrap();
    data[at..at + 40].fill(b'x');
    assert!(matches!(try_compress(&data), Err(IdpError::Decode { .. })));
}

#[test]
fn damaged_files_never_panic() {
    let mut builder = Builder::new();
    let image = builder.image(120, 90, photograph(120, 90));
    builder.page("q 30 0 0 20 0 0 cm /A Do Q", &[("A", image)]);
    let data = builder.finish(Dictionary::new());
    for seed in 0..400usize {
        let mut broken = data.clone();
        for i in 0..1 + seed % 6 {
            let at = (noise(seed * 7 + i) + 4) as usize * data.len() / 9 + seed * 13 + i * 101;
            let at = at % data.len();
            broken[at] = (seed * 31 + i * 17) as u8;
        }
        if seed % 5 == 0 {
            broken.truncate(data.len() * (seed % 97) / 97);
        }
        let _ = compress_pdf(&broken, &CompressOptions::new(CompressionLevel::Small));
    }
}

#[test]
fn documents_without_images_look_exactly_the_same() {
    for name in ["multi_page_stress.pdf", "structured_report.pdf"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/pdf");
        let data = std::fs::read(path.join(name)).unwrap();
        let result = compress(&data, CompressionLevel::Small);
        assert!(
            result.data.len() < data.len(),
            "{name}: {:?}",
            result.report
        );
        assert_eq!(difference(&data, &result.data), 0.0, "{name}");
    }
}
