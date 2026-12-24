//! Geometric types for the Olga pipeline.
//!
//! All coordinates are normalized to 0.0–1.0 relative to the effective
//! page dimensions (after rotation, using CropBox). Y=0.0 is the TOP of the page.

use serde::{Deserialize, Serialize};
use std::fmt;

// ---------------------------------------------------------------------------
// Point
// ---------------------------------------------------------------------------

/// A 2D point in normalized coordinates (0.0–1.0).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Euclidean distance to another point (in normalized coordinate space).
    pub fn distance(&self, other: &Point) -> f32 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

// ---------------------------------------------------------------------------
// BoundingBox
// ---------------------------------------------------------------------------

/// Axis-aligned bounding box in normalized page coordinates.
///
/// Multiply by the page's `effective_width` / `effective_height` to get
/// points.
///
/// - `x`, `y`: top-left corner (0.0–1.0)
/// - `width`, `height`: extent (0.0–1.0)
///
/// All values are relative to the effective page dimensions (after rotation).
/// Y=0.0 is the TOP of the page.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoundingBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl BoundingBox {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge (x + width).
    #[inline]
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge (y + height).
    #[inline]
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Center point.
    pub fn center(&self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Area of the bounding box.
    #[inline]
    pub fn area(&self) -> f32 {
        self.width * self.height
    }

    /// Returns `true` if this box overlaps with `other` (non-zero intersection).
    pub fn overlaps(&self, other: &BoundingBox) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    /// Returns the intersection of two bounding boxes, or `None` if they don't overlap.
    pub fn intersection(&self, other: &BoundingBox) -> Option<BoundingBox> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());

        if right > x && bottom > y {
            Some(BoundingBox::new(x, y, right - x, bottom - y))
        } else {
            None
        }
    }

    /// Returns `true` if this box fully contains `other`.
    pub fn contains(&self, other: &BoundingBox) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    /// Returns `true` if this box contains the given point.
    pub fn contains_point(&self, point: &Point) -> bool {
        point.x >= self.x
            && point.x <= self.right()
            && point.y >= self.y
            && point.y <= self.bottom()
    }

    /// Returns the smallest bounding box that contains both `self` and `other`.
    pub fn merge(&self, other: &BoundingBox) -> BoundingBox {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        BoundingBox::new(x, y, right - x, bottom - y)
    }

    /// Minimum distance between the edges of two bounding boxes.
    /// Returns 0.0 if they overlap.
    pub fn distance(&self, other: &BoundingBox) -> f32 {
        let dx = if self.right() < other.x {
            other.x - self.right()
        } else if other.right() < self.x {
            self.x - other.right()
        } else {
            0.0
        };

        let dy = if self.bottom() < other.y {
            other.y - self.bottom()
        } else if other.bottom() < self.y {
            self.y - other.bottom()
        } else {
            0.0
        };

        (dx * dx + dy * dy).sqrt()
    }

    /// Vertical gap between this box and another (positive = other is below,
    /// negative = overlapping vertically).
    pub fn vertical_gap(&self, other: &BoundingBox) -> f32 {
        other.y - self.bottom()
    }

    /// Horizontal gap between this box and another (positive = other is to the right,
    /// negative = overlapping horizontally).
    pub fn horizontal_gap(&self, other: &BoundingBox) -> f32 {
        other.x - self.right()
    }

    /// Returns `true` if this box and `other` have significant horizontal overlap.
    /// `threshold` is the fraction of the smaller width that must overlap (0.0–1.0).
    pub fn horizontally_aligned(&self, other: &BoundingBox, threshold: f32) -> bool {
        let overlap_start = self.x.max(other.x);
        let overlap_end = self.right().min(other.right());
        let overlap = (overlap_end - overlap_start).max(0.0);
        let min_width = self.width.min(other.width);
        if min_width <= 0.0 {
            return false;
        }
        overlap / min_width >= threshold
    }

    /// Returns `true` if this box and `other` share similar X alignment
    /// (left edges within `tolerance`).
    pub fn left_aligned(&self, other: &BoundingBox, tolerance: f32) -> bool {
        (self.x - other.x).abs() <= tolerance
    }

    /// Validates that this bounding box has sensible normalized values.
    pub fn is_valid(&self) -> bool {
        self.x >= 0.0
            && self.y >= 0.0
            && self.width >= 0.0
            && self.height >= 0.0
            && self.right() <= 1.0 + f32::EPSILON
            && self.bottom() <= 1.0 + f32::EPSILON
    }
}

impl fmt::Display for BoundingBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[({:.3}, {:.3}) {}x{}]",
            self.x, self.y, self.width, self.height
        )
    }
}

// ---------------------------------------------------------------------------
// RawBox (pre-normalization coordinates)
// ---------------------------------------------------------------------------

/// Raw rectangle in absolute (points) coordinates, as stored in the PDF/format.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RawBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RawBox {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

// ---------------------------------------------------------------------------
// PageDimensions
// ---------------------------------------------------------------------------

/// Page dimensions and transformation metadata.
///
/// Used to normalize raw coordinates (from PDFs, etc.) into the 0.0–1.0 range.
/// Raw coordinates and the two boxes are in the format's own units; the
/// "effective" dimensions are the size of the page as displayed, in points:
/// cropped, rotated and scaled by [`user_unit`](Self::user_unit).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageDimensions {
    /// Physical page rectangle (PDF MediaBox or equivalent).
    pub media_box: RawBox,
    /// Visible page rectangle (PDF CropBox, defaults to media_box).
    pub crop_box: RawBox,
    /// Clockwise rotation applied when the page is displayed (0, 90, 180, 270).
    pub rotation: u16,
    /// Points per raw unit (PDF `/UserUnit`, 1.0 almost everywhere).
    #[serde(default = "one_point")]
    pub user_unit: f32,
    /// Displayed width in points.
    pub effective_width: f32,
    /// Displayed height in points.
    pub effective_height: f32,
}

fn one_point() -> f32 {
    1.0
}

impl PageDimensions {
    /// Create PageDimensions from a media box, optional crop box, and rotation.
    ///
    /// If `crop_box` is `None`, it defaults to `media_box`.
    /// A rotation other than 0, 90, 180, or 270 counts as 0.
    pub fn new(media_box: RawBox, crop_box: Option<RawBox>, rotation: u16) -> Self {
        let rotation = match rotation {
            0 | 90 | 180 | 270 => rotation,
            _ => 0,
        };
        let crop_box = crop_box.unwrap_or(media_box);
        let (effective_width, effective_height) = match rotation {
            90 | 270 => (crop_box.height, crop_box.width),
            _ => (crop_box.width, crop_box.height),
        };
        Self {
            media_box,
            crop_box,
            rotation,
            user_unit: 1.0,
            effective_width,
            effective_height,
        }
    }

    /// Set the size of one raw unit in points. Values that are not a positive
    /// number leave the page unscaled.
    pub fn with_user_unit(self, user_unit: f32) -> Self {
        if !(user_unit.is_finite() && user_unit > 0.0) {
            return self;
        }
        let rescale = user_unit / self.user_unit;
        Self {
            user_unit,
            effective_width: self.effective_width * rescale,
            effective_height: self.effective_height * rescale,
            ..self
        }
    }

    /// Normalize a raw point (in format-native coordinates) to 0.0–1.0.
    ///
    /// For PDF: raw coordinates have Y=0 at BOTTOM. This method flips Y.
    /// The `flip_y` parameter controls whether Y-axis inversion is applied
    /// (true for PDF, false for formats where Y=0 is already at top).
    pub fn normalize_point(&self, raw_x: f32, raw_y: f32, flip_y: bool) -> Point {
        let (x, y) = self.displayed_point(raw_x, raw_y, flip_y);
        Point::new(
            (x * self.user_unit / self.effective_width).clamp(0.0, 1.0),
            (y * self.user_unit / self.effective_height).clamp(0.0, 1.0),
        )
    }

    /// Normalize a raw bounding box to 0.0–1.0, keeping only the part that
    /// lies on the displayed page.
    ///
    /// `flip_y`: true for PDF (Y=0 at bottom), false otherwise.
    pub fn normalize_bbox(
        &self,
        raw_x: f32,
        raw_y: f32,
        raw_width: f32,
        raw_height: f32,
        flip_y: bool,
    ) -> BoundingBox {
        let a = self.normalize_point(raw_x, raw_y, flip_y);
        let b = self.normalize_point(raw_x + raw_width, raw_y + raw_height, flip_y);
        BoundingBox::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }

    /// Normalize a raw length (a stroke width) against the displayed width.
    pub fn normalize_length(&self, raw_length: f32) -> f32 {
        raw_length * self.user_unit / self.effective_width.max(1.0)
    }

    /// Raw point to raw units from the top-left corner of the displayed page.
    fn displayed_point(&self, raw_x: f32, raw_y: f32, flip_y: bool) -> (f32, f32) {
        let RawBox { width, height, .. } = self.crop_box;
        let x = raw_x - self.crop_box.x;
        let y = raw_y - self.crop_box.y;
        let y = if flip_y { height - y } else { y };

        match self.rotation {
            90 => (height - y, x),
            180 => (width - x, height - y),
            270 => (y, width - x),
            _ => (x, y),
        }
    }
}

impl fmt::Display for PageDimensions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Page({}x{}, rot={}°)",
            self.effective_width, self.effective_height, self.rotation
        )
    }
}
