//! The smaller forms of an image, and how they are written.

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};

use super::bitmap::Bitmap;
use super::jbig2;
use super::layers::{Analysis, Layers, Patch, SmallImage};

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
    ink_colors: SmallImage,
    stencils: Stencils,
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

/// Put a replacement in the place of an image, and return the image. What it
/// needs besides gets new numbers, after all the others.
pub(super) fn replace(
    document: &mut Document,
    id: ObjectId,
    replacement: Replacement,
) -> Option<Object> {
    let stream = match replacement {
        Replacement::Lossless(stream) | Replacement::Photo(stream) => stream,
        Replacement::Layered(page) => {
            let image = document.objects.get(&id)?.as_stream().ok()?.dict.clone();
            page.into_form(document, &image)
        }
    };
    document.objects.insert(id, Object::Stream(stream))
}

/// The one-bit images of a page. They only depend on its analysis.
#[derive(Debug, Clone)]
pub(super) struct Stencils {
    ink: Stream,
    overprint: Option<(Stream, Vec<u8>)>,
}

impl Stencils {
    pub(super) fn new(analysis: &Analysis) -> Self {
        let stencil = |bitmap: &Bitmap| {
            let dict = dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => bitmap.width() as i64,
                "Height" => bitmap.height() as i64,
                "ImageMask" => true,
                "BitsPerComponent" => 1,
                "Filter" => "JBIG2Decode",
            };
            Stream::new(dict, jbig2::encode(bitmap)).with_compression(false)
        };
        let overprint = analysis.overprint.as_ref();
        Self {
            ink: stencil(&analysis.ink),
            overprint: overprint.map(|(bitmap, color)| (stencil(bitmap), color.clone())),
        }
    }
}

pub(super) fn jpeg_stream(mut dict: Dictionary, image: SmallImage) -> Stream {
    dict.set("Width", image.width as i64);
    dict.set("Height", image.height as i64);
    dict.set("BitsPerComponent", 8);
    dict.set("Filter", "DCTDecode");
    dict.remove(b"DecodeParms");
    Stream::new(dict, image.jpeg).with_compression(false)
}

impl LayeredPage {
    pub(super) fn new(layers: Layers, stencils: Stencils, colorspace: Object) -> Self {
        Self {
            stencils,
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
            + self.stencils.ink.content.len()
            + self
                .stencils
                .overprint
                .as_ref()
                .map_or(0, |(s, _)| s.content.len())
            + patches.sum::<usize>()
    }

    /// Add the layers to the document, and return the form that paints them.
    ///
    /// The form fills the unit square, as the image it replaces did, so the
    /// pages do not change.
    fn into_form(self, document: &mut Document, image: &Dictionary) -> Stream {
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
        let ink = document.add_object(self.stencils.ink);
        let mut colors = picture(self.ink_colors);
        colors.dict.set("Mask", ink);
        objects.set("Ink", document.add_object(colors));
        if let Some((stencil, color)) = self.stencils.overprint {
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
