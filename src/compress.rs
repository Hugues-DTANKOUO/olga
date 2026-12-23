//! PDF compression.
//!
//! Most of the weight of a PDF is not information. Scans are stored as
//! photographs of text, at resolutions nobody sees; exports keep thumbnails,
//! private data of the program that made them, and several copies of the same
//! font. This module stores the same document in less room:
//!
//! - **Scanned pages** are split into ink, colours and paper, each stored the
//!   way that suits it. The text stays sharp and keeps its scanned shapes:
//!   nothing is recognized, retyped or substituted.
//! - **Photographs** get the resolution their size on the page calls for.
//! - **Everything else** (text, fonts, links, forms, tags, attachments) keeps
//!   its content, coded more tightly.
//!
//! Every layered page is compared with the original before it is accepted,
//! and the compressed file is read back and checked against the source. A
//! document that would lose something, or gain nothing, is returned as it
//! came. The result depends only on the input: no model, no randomness, no
//! network.
//!
//! ```no_run
//! use olga::compress::{CompressOptions, compress_pdf};
//!
//! let scan = std::fs::read("scan.pdf")?;
//! let result = compress_pdf(&scan, &CompressOptions::default())?;
//! println!("{} → {}", result.report.original_size, result.report.compressed_size);
//! std::fs::write("scan.small.pdf", &result.data)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::num::NonZeroUsize;

use serde::Serialize;

use crate::error::IdpResult;

mod document;
mod images;
mod jbig2;
mod jpeg;
mod layers;
mod placement;
mod raster;

use images::ImageSettings;
use layers::LayerSettings;

/// How much a compression may change the images of a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum CompressionLevel {
    /// Every pixel is kept. Only the coding changes.
    Lossless,
    /// No visible difference at reading size, and text stays sharp when
    /// enlarged. Suited to storing documents.
    #[default]
    Balanced,
    /// Text stays sharp at reading size, photographs lose detail. Suited to
    /// sending documents.
    Small,
}

/// Options of [`compress_pdf`].
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CompressOptions {
    /// Detail to start from.
    pub level: CompressionLevel,
    /// Size to reach, in bytes. Detail is lowered step by step from `level`
    /// until the document fits, and never below what stays readable:
    /// [`CompressionReport::target_met`] tells whether it was enough.
    pub target_size: Option<usize>,
    /// Images processed at once. Each takes up to about 100 MB of memory for
    /// a page scanned at 300 dpi. By default, one per processor, up to 6.
    pub threads: Option<NonZeroUsize>,
}

impl CompressOptions {
    pub fn new(level: CompressionLevel) -> Self {
        Self {
            level,
            ..Self::default()
        }
    }

    pub fn with_target_size(mut self, bytes: usize) -> Self {
        self.target_size = Some(bytes);
        self
    }

    pub fn with_threads(mut self, threads: NonZeroUsize) -> Self {
        self.threads = Some(threads);
        self
    }
}

/// A compressed document.
#[derive(Debug, Clone)]
pub struct CompressedPdf {
    /// The document: the original bytes if [`CompressionReport::unchanged`]
    /// says so.
    pub data: Vec<u8>,
    pub report: CompressionReport,
}

/// What a compression did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct CompressionReport {
    pub original_size: usize,
    pub compressed_size: usize,
    pub pages: usize,
    pub images: ImageCounts,
    /// Whether [`CompressOptions::target_size`] was reached, if there was one.
    pub target_met: Option<bool>,
    /// Why the document was returned as it came, if it was.
    pub unchanged: Option<UnchangedReason>,
}

/// What became of the images of a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[non_exhaustive]
pub struct ImageCounts {
    /// Scanned pages split into ink, colours and paper.
    pub layered: usize,
    /// Photographs stored with less detail.
    pub reduced: usize,
    /// Images coded more tightly, with the same pixels.
    pub recoded: usize,
    /// Images left as they were.
    pub kept: usize,
}

/// Why a document was returned as it came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum UnchangedReason {
    /// It carries a digital signature, which any change would break.
    Signed,
    /// Compressing it saves nothing, or less than one percent.
    AlreadyCompact,
}

/// Compress a PDF document.
///
/// # Errors
///
/// [`IdpError::UnsupportedFormat`] when `data` is not a PDF,
/// [`IdpError::EncryptedDocument`] when it is protected, since the protection
/// would be lost, and [`IdpError::Decode`] when it is too damaged to be
/// rewritten with the certainty that nothing is missing.
///
/// [`IdpError::UnsupportedFormat`]: crate::error::IdpError::UnsupportedFormat
/// [`IdpError::EncryptedDocument`]: crate::error::IdpError::EncryptedDocument
/// [`IdpError::Decode`]: crate::error::IdpError::Decode
pub fn compress_pdf(data: &[u8], options: &CompressOptions) -> IdpResult<CompressedPdf> {
    document::compress(data, options)
}

/// Detail kept at each step, from the most to the least.
///
/// The last one is the least that stays comfortable to read: small print is
/// still legible at 150 dpi, and no longer below.
const STEPS: [ImageSettings; 4] = {
    const fn step(
        (photo_dpi, photo_quality): (f64, u8),
        ink_dpi: f64,
        (paper_dpi, color_dpi, layer_quality): (f64, f64, u8),
        (patch_dpi, patch_quality): (f64, u8),
    ) -> ImageSettings {
        ImageSettings {
            photo_dpi,
            photo_quality,
            ink_dpi,
            layers: LayerSettings {
                paper_dpi,
                color_dpi,
                layer_quality,
                patch_dpi,
                patch_quality,
            },
        }
    }
    [
        step((200.0, 78), 300.0, (100.0, 50.0, 60), (175.0, 75)),
        step((150.0, 68), 200.0, (75.0, 40.0, 45), (130.0, 60)),
        step((130.0, 58), 170.0, (72.0, 30.0, 35), (110.0, 50)),
        step((110.0, 48), 150.0, (60.0, 30.0, 30), (100.0, 45)),
    ]
};

impl CompressionLevel {
    /// The steps this level may go through, the first one being its own.
    fn steps(self) -> &'static [ImageSettings] {
        match self {
            Self::Lossless => &[],
            Self::Balanced => &STEPS,
            Self::Small => &STEPS[1..],
        }
    }
}
