//! Reads the images of a document and finds each a smaller form.

use lopdf::{Dictionary, Document, Object, Stream, dictionary};

use super::jbig2::{self, Bitmap};
use super::jpeg::{self, Colors};
use super::layers::{self, LayerSettings, Layers, Patch, SmallImage};
use super::placement::Placement;
use super::raster::Raster;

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

/// The smaller form found for an image.
#[derive(Debug, Clone)]
pub(super) enum Replacement {
    /// The same pixels, in a more compact coding.
    Lossless(Stream),
    Photo(Stream),
    /// A form that paints the layers of a page, and the streams it uses.
    Layered(Box<LayeredPage>),
}

/// The layers of a page, ready to be written.
#[derive(Debug, Clone)]
pub(super) struct LayeredPage {
    paper: SmallImage,
    ink: Stream,
    ink_colors: SmallImage,
    overprint: Option<(Stream, Vec<u8>)>,
    patches: Vec<Patch>,
    colorspace: Object,
}

impl Replacement {
    pub(super) fn size(&self) -> usize {
        match self {
            Self::Lossless(stream) | Self::Photo(stream) => stream.content.len(),
            Self::Layered(page) => page.size(),
        }
    }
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
    let rows = packed.get(..stride * height)?.chunks_exact(stride);
    // In JBIG2 a set bit is black, which PDF reads as a sample of 0.
    let pixels = rows
        .flat_map(|row| (0..width).map(|x| 1 - (row[x / 8] >> (7 - x % 8) & 1)))
        .collect();
    let bitmap = Bitmap {
        width,
        height,
        pixels,
    };
    let mut recoded = Stream::new(dict.clone(), jbig2::encode(&bitmap)).with_compression(false);
    recoded.dict.remove(b"DecodeParms");
    recoded.dict.set("Filter", "JBIG2Decode");
    (recoded.content.len() < stream.content.len()).then_some(Replacement::Lossless(recoded))
}

/// Store an image with the detail its size on the page calls for.
pub(super) fn reduce(
    document: &Document,
    stream: &Stream,
    placement: Placement,
    can_layer: bool,
    settings: &ImageSettings,
) -> Option<Replacement> {
    /// Changing pixels must be worth it.
    const MAX_RATIO: f64 = 0.8;
    let source = read_pixels(document, stream)?;
    let colorspace = stream.dict.get(b"ColorSpace").ok()?;
    let limit = (stream.content.len() as f64 * MAX_RATIO) as usize;
    // A gray JPEG in place of a colour one needs a gray colour space, which
    // is only known for the device one.
    let (raster, colorspace) = match colorspace.as_name() {
        Ok(b"DeviceRGB") => {
            let raster = source.raster.into_gray_if_colorless();
            let name: &[u8] = if raster.channels == 1 {
                b"DeviceGray"
            } else {
                b"DeviceRGB"
            };
            (raster, Object::Name(name.to_vec()))
        }
        _ => (source.raster, colorspace.clone()),
    };
    let dpi_x = raster.width as f64 / placement.width;
    let dpi_y = raster.height as f64 / placement.height;
    if !(dpi_x.is_finite() && dpi_y.is_finite()) {
        return None;
    }

    let photo = || {
        if source.is_artwork {
            return None;
        }
        let shrunk = shrink(&raster, dpi_x, dpi_y, settings.photo_dpi);
        let small = shrunk.as_ref().unwrap_or(&raster);
        let jpeg = jpeg::encode(small, settings.photo_quality, Colors::Halved)?;
        // Coding a JPEG again adds its losses to the previous ones: only do it
        // when the source is much finer than needed.
        if shrunk.is_none()
            && let Some(source) = jpeg::coarseness(&stream.content)
            && source * 5 > jpeg::coarseness(&jpeg)? * 4
        {
            return None;
        }
        let mut dict = stream.dict.clone();
        dict.set("ColorSpace", colorspace.clone());
        let image = SmallImage {
            width: small.width,
            height: small.height,
            jpeg,
        };
        Some(Replacement::Photo(jpeg_stream(dict, image)))
    };
    let layered = || {
        let is_page = placement.width * placement.height > 12.0;
        let is_regular = (dpi_x / dpi_y - 1.0).abs() < 0.05;
        if !(can_layer && is_page && is_regular && placement.opaque && dpi_x > 140.0) {
            return None;
        }
        let page = shrink(&raster, dpi_x, dpi_y, settings.ink_dpi);
        let dpi = dpi_x.min(settings.ink_dpi);
        let layers = layers::split(page.as_ref().unwrap_or(&raster), dpi, &settings.layers)?;
        let page = LayeredPage::new(layers, colorspace.clone());
        Some(Replacement::Layered(Box::new(page)))
    };
    // Layers keep the text sharper than any photograph of the same size, so
    // the photograph is only tried when they do not apply.
    layered()
        .filter(|page| page.size() < limit)
        .or_else(|| photo().filter(|image| image.size() < limit))
}

struct Pixels {
    raster: Raster,
    /// Drawn rather than photographed: JPEG would blur it, and take more room.
    is_artwork: bool,
}

/// Decode a gray or colour image. `None` for the kinds left as they are.
fn read_pixels(document: &Document, stream: &Stream) -> Option<Pixels> {
    let dict = &stream.dict;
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
    let channels = channels(document, dict)?;
    let (width, height) = dimensions(document, dict)?;

    let filters = stream.filters().unwrap_or_default();
    let raster = match filters.split_last() {
        Some((&b"DCTDecode", others)) if others.iter().all(|f| is_general_filter(f)) => {
            let transform = value(b"DecodeParms").is_some_and(|parameters| {
                let list = parameters.as_array().map_or(&[][..], Vec::as_slice);
                list.iter()
                    .chain([parameters])
                    .any(|p| p.as_dict().is_ok_and(|p| p.has(b"ColorTransform")))
            });
            if transform {
                return None;
            }
            let decoded;
            let data = if others.is_empty() {
                &stream.content
            } else {
                let mut wrapped = stream.clone();
                let names = others.iter().map(|f| Object::Name(f.to_vec())).collect();
                wrapped.dict.set("Filter", Object::Array(names));
                wrapped.dict.remove(b"DecodeParms");
                decoded = wrapped
                    .get_plain_content_with_limit(width * height * channels + 65_536)
                    .ok()?;
                &decoded
            };
            jpeg::decode(data, MAX_PIXELS)?
        }
        _ if filters.iter().all(|f| is_general_filter(f)) => {
            let length = width * height * channels;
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
        _ => return None,
    };
    let is_jpeg = filters.last() == Some(&&b"DCTDecode"[..]);
    ((raster.width, raster.height, raster.channels) == (width, height, channels)).then(|| Pixels {
        is_artwork: !is_jpeg && is_artwork(&raster),
        raster,
    })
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

/// Reduce an image to `target` dpi. `None` if it is already close to it:
/// resampling by a few percent softens the image and saves nothing.
fn shrink(raster: &Raster, dpi_x: f64, dpi_y: f64, target: f64) -> Option<Raster> {
    let scale_x = (target / dpi_x).min(1.0);
    let scale_y = (target / dpi_y).min(1.0);
    if scale_x.min(scale_y) > 0.87 {
        return None;
    }
    let side = |size: usize, scale: f64| ((size as f64 * scale).round() as usize).max(1);
    Some(raster.reduce(side(raster.width, scale_x), side(raster.height, scale_y)))
}

fn jpeg_stream(mut dict: Dictionary, image: SmallImage) -> Stream {
    dict.set("Width", image.width as i64);
    dict.set("Height", image.height as i64);
    dict.set("BitsPerComponent", 8);
    dict.set("Filter", "DCTDecode");
    dict.remove(b"DecodeParms");
    Stream::new(dict, image.jpeg).with_compression(false)
}

impl LayeredPage {
    fn new(layers: Layers, colorspace: Object) -> Self {
        let stencil = |bitmap: &Bitmap| {
            let dict = dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => bitmap.width as i64,
                "Height" => bitmap.height as i64,
                "ImageMask" => true,
                "BitsPerComponent" => 1,
                "Filter" => "JBIG2Decode",
            };
            Stream::new(dict, jbig2::encode(bitmap)).with_compression(false)
        };
        Self {
            ink: stencil(&layers.ink),
            overprint: layers
                .overprint
                .map(|(bitmap, color)| (stencil(&bitmap), color)),
            paper: layers.paper,
            ink_colors: layers.ink_colors,
            patches: layers.patches,
            colorspace,
        }
    }

    fn size(&self) -> usize {
        /// Dictionaries and content of the form, then of each patch.
        const FORM: usize = 900;
        const PATCH: usize = 200;
        let patches = self.patches.iter().map(|p| p.image.jpeg.len() + PATCH);
        FORM + self.paper.jpeg.len()
            + self.ink_colors.jpeg.len()
            + self.ink.content.len()
            + self.overprint.as_ref().map_or(0, |(s, _)| s.content.len())
            + patches.sum::<usize>()
    }

    /// Add the layers to the document, and return the form that paints them.
    ///
    /// The form fills the unit square, as the image it replaces did, so the
    /// pages do not change.
    pub(super) fn into_form(self, document: &mut Document, image: &Dictionary) -> Stream {
        let colorspace = self.colorspace;
        let picture = |image: SmallImage| {
            let dict = dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "ColorSpace" => colorspace.clone(),
                "Interpolate" => true,
            };
            jpeg_stream(dict, image)
        };

        let mut objects = Dictionary::new();
        let mut content = String::from("/Paper Do /Ink Do");
        objects.set("Paper", document.add_object(picture(self.paper)));
        let ink = document.add_object(self.ink);
        let mut colors = picture(self.ink_colors);
        colors.dict.set("Mask", ink);
        objects.set("Ink", document.add_object(colors));
        if let Some((stencil, color)) = self.overprint {
            objects.set("Over", document.add_object(stencil));
            content += " /Colors cs";
            for value in color {
                content += &format!(" {:.3}", f64::from(value) / 255.0);
            }
            content += " sc /Over Do";
        }
        for (i, patch) in self.patches.into_iter().enumerate() {
            content += &format!(
                " q {:.6} 0 0 {:.6} {:.6} {:.6} cm /Patch{i} Do Q",
                patch.width,
                patch.height,
                patch.x,
                1.0 - patch.y - patch.height,
            );
            objects.set(
                format!("Patch{i}"),
                document.add_object(picture(patch.image)),
            );
        }

        let mut form = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 1.into(), 1.into()],
            "Resources" => dictionary! {
                "XObject" => objects,
                "ColorSpace" => dictionary! { "Colors" => colorspace.clone() },
            },
        };
        for key in ["OC", "StructParent", "Metadata"] {
            if let Ok(value) = image.get(key.as_bytes()) {
                form.set(key, value.clone());
            }
        }
        let mut form = Stream::new(form, content.into_bytes());
        // Left as it is when it would not shrink.
        let _ = form.compress();
        form
    }
}
