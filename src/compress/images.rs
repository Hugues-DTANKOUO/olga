//! Reads the images of a document and finds each a smaller form.

use std::cell::OnceCell;

use lopdf::{Dictionary, Document, Object, Stream};

use super::bitmap::Bitmap;
use super::jbig2;
use super::jpeg::{self, Colors};
use super::layers::{Analysis, LayerSettings, SmallImage};
use super::placement::Placement;
use super::raster::Raster;
use super::replacement::{LayeredPage, Replacement, Stencils, jpeg_stream};
use super::streams::{compressed_again, is_flate};

/// Largest image that is decoded. An A0 poster at 200 dpi has 62 megapixels.
const MAX_PIXELS: usize = 100_000_000;

/// How much detail images keep.
#[derive(Debug, Clone, Copy)]
pub(super) struct ImageSettings {
    pub(super) photo_dpi: f64,
    pub(super) photo_quality: u8,
    /// Resolution of the text on layered pages.
    pub(super) ink_dpi: f64,
    pub(super) layers: LayerSettings,
}

/// Code a one-bit image without loss as JBIG2.
pub(super) fn recode_bits(document: &Document, stream: &Stream) -> Option<Replacement> {
    let dict = &stream.dict;
    let value = |key: &[u8]| dict.get_deref(key, document).ok();
    let is_mask = value(b"ImageMask").is_some_and(|v| matches!(v, Object::Boolean(true)));
    let bits = value(b"BitsPerComponent").and_then(|v| v.as_i64().ok());
    let is_bitmap = is_mask || (bits == Some(1) && channels(document, dict)? == 1);
    if !is_bitmap {
        return None;
    }
    if stream
        .filters()
        .is_ok_and(|filters| filters.iter().any(|f| !is_general_filter(f)))
    {
        return None;
    }
    let (width, height) = dimensions(document, dict)?;
    let stride = width.div_ceil(8);
    let packed = stream
        .get_plain_content_with_limit(stride * height + 4096)
        .ok()?;
    let bitmap = Bitmap::from_samples(width, height, packed.get(..stride * height)?);
    let mut recoded = Stream::new(dict.clone(), jbig2::encode(&bitmap)).with_compression(false);
    recoded.dict.remove(b"DecodeParms");
    recoded.dict.set("Filter", "JBIG2Decode");
    (recoded.content.len() < stream.content.len()).then_some(Replacement::Lossless(recoded))
}

/// An image that could take less room, known by its description only.
#[derive(Debug, Clone)]
pub(super) struct Candidate {
    width: usize,
    height: usize,
    channels: usize,
    dpi: (f64, f64),
    /// Painted as a whole page, which layers may replace.
    is_page: bool,
}

impl Candidate {
    pub(super) fn new(
        document: &Document,
        stream: &Stream,
        placement: Placement,
        can_layer: bool,
    ) -> Option<Self> {
        let (width, height, channels) = describe(document, stream)?;
        let dpi_x = width as f64 / placement.width;
        let dpi_y = height as f64 / placement.height;
        if !(dpi_x.is_finite() && dpi_y.is_finite()) {
            return None;
        }
        let is_large = placement.width * placement.height > 12.0;
        let is_regular = (dpi_x / dpi_y - 1.0).abs() < 0.05;
        Some(Self {
            width,
            height,
            channels,
            dpi: (dpi_x, dpi_y),
            is_page: can_layer && is_large && is_regular && placement.opaque && dpi_x > 140.0,
        })
    }

    pub(super) fn is_page(&self) -> bool {
        self.is_page
    }

    pub(super) fn pixels(&self) -> usize {
        self.width * self.height
    }

    /// Whether some smaller form may exist. When it cannot, the image does
    /// not even have to be decoded.
    pub(super) fn may_shrink(&self, stream: &Stream, settings: &ImageSettings) -> bool {
        self.is_page
            || self.reduced_size(settings.photo_dpi).is_some()
            || !is_as_coarse(&stream.content, settings.photo_quality)
    }

    /// Size of the image at `target` dpi. `None` if it is already close to
    /// it: resampling by a few percent softens the image and saves nothing.
    fn reduced_size(&self, target: f64) -> Option<(usize, usize)> {
        let scale_x = (target / self.dpi.0).min(1.0);
        let scale_y = (target / self.dpi.1).min(1.0);
        if scale_x.min(scale_y) > 0.87 {
            return None;
        }
        let side = |size: usize, scale: f64| ((size as f64 * scale).round() as usize).max(1);
        Some((side(self.width, scale_x), side(self.height, scale_y)))
    }

    /// Decode the image, to find it smaller forms.
    ///
    /// `is_tight` tells that no other lossless coding of it is worth trying.
    pub(super) fn open<'a>(&'a self, stream: &'a Stream, is_tight: bool) -> Option<Opened<'a>> {
        let raster = self.decode(stream)?;
        let is_jpeg = stream.filters().unwrap_or_default().last() == Some(&&b"DCTDecode"[..]);
        let is_artwork = !is_jpeg && is_artwork(&raster);
        let colorspace = stream.dict.get(b"ColorSpace").ok()?;
        // A gray JPEG in place of a colour one needs a gray colour space,
        // which is only known for the device one.
        let (raster, colorspace) = match colorspace.as_name() {
            Ok(b"DeviceRGB") => {
                let raster = raster.into_gray_if_colorless();
                let name = match raster.channels {
                    1 => "DeviceGray",
                    _ => "DeviceRGB",
                };
                (raster, name.into())
            }
            _ => (raster, colorspace.clone()),
        };
        Some(Opened {
            candidate: self,
            stream,
            raster,
            colorspace,
            is_artwork,
            is_tight,
            tighter: OnceCell::new(),
            split: None,
        })
    }

    fn decode(&self, stream: &Stream) -> Option<Raster> {
        let (width, height, channels) = (self.width, self.height, self.channels);
        let length = width * height * channels;
        let filters = stream.filters().unwrap_or_default();
        let raster = match filters.split_last() {
            Some((&b"DCTDecode", [])) => jpeg::decode(&stream.content, MAX_PIXELS)?,
            Some((&b"DCTDecode", others)) => {
                let mut wrapped = stream.clone();
                let names = others.iter().map(|f| Object::Name(f.to_vec())).collect();
                wrapped.dict.set("Filter", Object::Array(names));
                wrapped.dict.remove(b"DecodeParms");
                let data = wrapped.get_plain_content_with_limit(length + 65_536).ok()?;
                jpeg::decode(&data, MAX_PIXELS)?
            }
            _ => {
                let mut samples = stream.get_plain_content_with_limit(length + 4096).ok()?;
                if samples.len() < length {
                    return None;
                }
                samples.truncate(length);
                Raster {
                    width,
                    height,
                    channels,
                    samples,
                }
            }
        };
        ((raster.width, raster.height, raster.channels) == (width, height, channels))
            .then_some(raster)
    }
}

/// An image being given smaller forms. One is decoded once, and analysed once
/// for each resolution, however many forms are asked for.
pub(super) struct Opened<'a> {
    candidate: &'a Candidate,
    stream: &'a Stream,
    raster: Raster,
    colorspace: Object,
    /// Drawn rather than photographed: JPEG would blur it, and take more room.
    is_artwork: bool,
    is_tight: bool,
    tighter: OnceCell<Option<Stream>>,
    split: Option<Split>,
}

/// A page at some resolution, and what was found in it.
struct Split {
    dpi: f64,
    size: Option<(usize, usize)>,
    /// `None` when it is the image itself.
    page: Option<Raster>,
    analysis: Analysis,
    stencils: Option<Stencils>,
}

impl Opened<'_> {
    /// Store the image with the detail its size on the page calls for.
    pub(super) fn form(&mut self, settings: &ImageSettings) -> Option<Replacement> {
        // Layers keep the text sharper than any photograph of the same size,
        // so the photograph is only tried when they do not apply.
        self.layered(settings)
            .filter(|page| self.is_worth_it(page))
            .or_else(|| self.photo(settings).filter(|photo| self.is_worth_it(photo)))
    }

    /// The image itself, more compact, if it was looked for.
    pub(super) fn into_tighter(self) -> Option<Option<Stream>> {
        self.tighter.into_inner()
    }

    /// Changing pixels must save a good part of the image.
    fn is_worth_it(&self, replacement: &Replacement) -> bool {
        const MAX_RATIO: f64 = 0.8;
        let size = replacement.size();
        let saves = |original: usize| size < (original as f64 * MAX_RATIO) as usize;
        let length = self.stream.content.len();
        // Coding the original again takes longer than all the rest. It never
        // makes a compressed photograph several times smaller.
        let is_obvious = !self.is_artwork && size < length / 4 && is_flate(self.stream);
        if self.is_tight || is_obvious || !saves(length) {
            return saves(length);
        }
        let tighter = self.tighter.get_or_init(|| compressed_again(self.stream));
        saves(tighter.as_ref().map_or(length, |s| s.content.len()))
    }

    fn photo(&self, settings: &ImageSettings) -> Option<Replacement> {
        let quality = settings.photo_quality;
        let size = self.candidate.reduced_size(settings.photo_dpi);
        if self.is_artwork || (size.is_none() && is_as_coarse(&self.stream.content, quality)) {
            return None;
        }
        let shrunk = size.map(|(width, height)| self.raster.reduce(width, height));
        let small = shrunk.as_ref().unwrap_or(&self.raster);
        let jpeg = jpeg::encode(small, quality, Colors::Halved)?;
        let mut dict = self.stream.dict.clone();
        dict.set("ColorSpace", self.colorspace.clone());
        let image = SmallImage {
            width: small.width,
            height: small.height,
            jpeg,
        };
        Some(Replacement::Photo(jpeg_stream(dict, image)))
    }

    fn layered(&mut self, settings: &ImageSettings) -> Option<Replacement> {
        if !self.candidate.is_page {
            return None;
        }
        let dpi = self.candidate.dpi.0.min(settings.ink_dpi);
        let size = self.candidate.reduced_size(settings.ink_dpi);
        let split = self
            .split
            .take()
            .filter(|split| (split.dpi, split.size) == (dpi, size))
            .unwrap_or_else(|| {
                let page = size.map(|(width, height)| self.raster.reduce(width, height));
                Split {
                    dpi,
                    size,
                    analysis: Analysis::new(page.as_ref().unwrap_or(&self.raster), dpi),
                    page,
                    stencils: None,
                }
            });
        let split = self.split.insert(split);
        let page = split.page.as_ref().unwrap_or(&self.raster);
        let layers = split.analysis.layers(page, dpi, &settings.layers)?;
        let stencils = split
            .stencils
            .get_or_insert_with(|| Stencils::new(&split.analysis));
        let page = LayeredPage::new(layers, stencils.clone(), self.colorspace.clone());
        Some(Replacement::Layered(Box::new(page)))
    }
}

/// Whether an image is a JPEG that gives up about as much detail as `quality`
/// would. Coding it again would only add its losses to the previous ones.
fn is_as_coarse(image: &[u8], quality: u8) -> bool {
    let Some(source) = jpeg::coarseness(image) else {
        return false;
    };
    // The tables of a JPEG depend on its quality, not on what it shows.
    let blank = Raster {
        width: 8,
        height: 8,
        channels: 1,
        samples: vec![0; 64],
    };
    jpeg::encode(&blank, quality, Colors::Halved)
        .and_then(|jpeg| jpeg::coarseness(&jpeg))
        .is_some_and(|target| source * 5 > target * 4)
}

/// Width, height and channels of a gray or colour image. `None` for the kinds
/// left as they are.
pub(super) fn describe(document: &Document, stream: &Stream) -> Option<(usize, usize, usize)> {
    let dict = &stream.dict;
    if dict.get(b"Subtype").and_then(Object::as_name).ok()? != b"Image" {
        return None;
    }
    let value = |key: &[u8]| dict.get_deref(key, document).ok();
    let is_mask = value(b"ImageMask").is_some_and(|v| matches!(v, Object::Boolean(true)));
    // A colour-key mask and a matte refer to exact sample values.
    let color_key = value(b"Mask").is_some_and(|mask| mask.as_array().is_ok());
    let matte = value(b"SMask")
        .and_then(|mask| mask.as_stream().ok())
        .is_some_and(|mask| mask.dict.has(b"Matte"));
    if is_mask || color_key || matte || value(b"Decode").is_some() || dict.has(b"SMaskInData") {
        return None;
    }
    if value(b"BitsPerComponent")?.as_i64().ok()? != 8 {
        return None;
    }
    let filters = stream.filters().unwrap_or_default();
    let general = match filters.split_last() {
        Some((&b"DCTDecode", others)) => {
            let transform = value(b"DecodeParms").is_some_and(|parameters| {
                let list = parameters.as_array().map_or(&[][..], Vec::as_slice);
                list.iter()
                    .chain([parameters])
                    .any(|p| p.as_dict().is_ok_and(|p| p.has(b"ColorTransform")))
            });
            if transform {
                return None;
            }
            others
        }
        _ => &filters[..],
    };
    if !general.iter().all(|filter| is_general_filter(filter)) {
        return None;
    }
    let (width, height) = dimensions(document, dict)?;
    Some((width, height, channels(document, dict)?))
}

/// Drawings and screenshots repeat the same colour from one pixel to the
/// next. Photographs and scans never do.
fn is_artwork(raster: &Raster) -> bool {
    let pixels = raster.samples.chunks_exact(raster.channels);
    let same = pixels.clone().zip(pixels.skip(1)).filter(|(a, b)| a == b);
    same.count() * 2 > raster.width * raster.height
}

/// Filters that compress any data, as opposed to images only.
fn is_general_filter(filter: &[u8]) -> bool {
    matches!(
        filter,
        b"FlateDecode" | b"LZWDecode" | b"ASCII85Decode" | b"ASCIIHexDecode" | b"RunLengthDecode"
    )
}

fn dimensions(document: &Document, dict: &Dictionary) -> Option<(usize, usize)> {
    let side = |key: &[u8]| {
        let value = dict.get_deref(key, document).ok()?.as_i64().ok()?;
        usize::try_from(value).ok().filter(|&side| side > 0)
    };
    let (width, height) = (side(b"Width")?, side(b"Height")?);
    (width.checked_mul(height)? <= MAX_PIXELS).then_some((width, height))
}

/// Number of samples of a pixel, for the colour spaces whose samples are
/// light or colour components.
fn channels(document: &Document, dict: &Dictionary) -> Option<usize> {
    let space = dict.get_deref(b"ColorSpace", document).ok()?;
    if let Ok(name) = space.as_name() {
        return match name {
            b"DeviceGray" => Some(1),
            b"DeviceRGB" => Some(3),
            _ => None,
        };
    }
    let space = space.as_array().ok()?;
    match space.first()?.as_name().ok()? {
        b"CalGray" => Some(1),
        b"CalRGB" => Some(3),
        b"ICCBased" => {
            let (_, profile) = document.dereference(space.get(1)?).ok()?;
            let components = profile.as_stream().ok()?.dict.get(b"N").ok()?;
            match components.as_i64().ok()? {
                1 => Some(1),
                3 => Some(3),
                _ => None,
            }
        }
        _ => None,
    }
}
