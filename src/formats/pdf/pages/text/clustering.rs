//! Skew-aware line clustering for raw PDF characters.
//!
//! A line is held to the baseline of its topmost char, so that it can neither
//! drift into the next one nor be led there step by step by the baselines of a
//! neighbouring column.

use std::cmp::Ordering;

use crate::formats::pdf::types::*;

/// Line-clustering tolerance as a fraction of the character's `font_size`.
///
/// Two chars belong to the same visual line when their baseline y-projections
/// (perpendicular to the estimated skew angle) differ by less than
/// `tolerance = font_size * LINE_CLUSTER_TOLERANCE`.
///
/// Industry reference:
/// - pdfminer.six `line_overlap = 0.5` (overlap ratio, ≈ 0.5·h tolerance)
/// - PDFBox default baseline tolerance ≈ 0.3·font_size
/// - pdfplumber `cluster_objects` tolerance defaults to a few points
///
/// We pick 0.30 (tighter than pdfminer.six's 0.50) because we cluster on
/// **baselines projected onto the page-normal axis** — skew has already
/// been factored out, so a tighter tolerance doesn't punish skewed scans.
const LINE_CLUSTER_TOLERANCE: f32 = 0.30;

/// Maximum absolute rotation (deg) at which a char is considered horizontal
/// for the purpose of skew estimation. Chars beyond this are outliers (rotated
/// stamps, watermarks).
const SKEW_MAX_ANGLE_DEG: f32 = 15.0;

/// Median absolute deviation (deg) above which we abandon the per-glyph
/// rotation signal and fall back to `theta = 0`. A well-formed skewed scan
/// has near-identical `rotation_degrees` on every glyph; a high MAD means
/// rotations are inconsistent (mixed inline rotated stamps, etc.).
const SKEW_MAD_MAX_DEG: f32 = 2.0;

/// Minimum number of horizontal chars required to trust the rotation median.
/// Below this, small samples are noisy and we default to `theta = 0`.
const SKEW_MIN_SAMPLE: usize = 3;

/// Cluster raw chars into visual lines, order the lines from the top of the
/// page down, and sort chars within each line by `x` (ascending) so that even
/// skewed or rotated-scan pages yield the correct reading order.
pub(super) fn cluster_chars_into_lines(chars: &[RawChar]) -> Vec<&RawChar> {
    let chars: Vec<&RawChar> = chars.iter().collect();
    order_horizontal_chars_by_line(&chars)
}

/// Estimate the page's text-baseline angle from the PDF text matrix encoded in
/// each character's `rotation_degrees`.
///
/// Why this works: `rotation_degrees = atan2(b, a)` where `(a, b, c, d)` is
/// the final text matrix pdf_oxide applied to the glyph. A producer placing
/// skewed text uses the same rotation across every glyph of that region, so
/// the median is the true skew — no geometric estimation needed.
///
/// Returns 0 when:
/// - too few samples (< `SKEW_MIN_SAMPLE`)
/// - rotations are inconsistent (MAD > `SKEW_MAD_MAX_DEG`)
/// - magnitude outside ±`SKEW_MAX_ANGLE_DEG` (treated as vertical/outlier)
fn estimate_line_angle_radians(chars: &[&RawChar]) -> f32 {
    let angles_deg: Vec<f32> = chars
        .iter()
        .map(|c| {
            // Normalize to [-180, 180] then keep only near-horizontal range.
            let r = c.rotation_degrees.rem_euclid(360.0);
            if r > 180.0 { r - 360.0 } else { r }
        })
        .filter(|r| r.abs() <= SKEW_MAX_ANGLE_DEG)
        .collect();

    if angles_deg.len() < SKEW_MIN_SAMPLE {
        return 0.0;
    }

    let median = median_f32(&angles_deg);
    let mad = median_abs_deviation(&angles_deg, median);
    if mad > SKEW_MAD_MAX_DEG {
        return 0.0;
    }
    median.to_radians()
}

/// Project a 2D point into the line frame: new X along baselines, new Y
/// perpendicular to baselines. Identity when `theta_rad ≈ 0`.
#[inline]
fn project_baseline(x: f32, y: f32, theta_rad: f32) -> (f32, f32) {
    if theta_rad.abs() < 1e-5 {
        return (x, y);
    }
    let (s, c) = theta_rad.sin_cos();
    // Forward rotation by -theta: inverts the skew so lines become horizontal
    // in the projected frame.
    let x_proj = x * c + y * s;
    let y_proj = -x * s + y * c;
    (x_proj, y_proj)
}

/// Baseline reference point for a char: origin_x/origin_y when available
/// (typographic baseline), otherwise the bbox bottom-left (y-up).
#[inline]
fn baseline_point(ch: &RawChar) -> (f32, f32) {
    if ch.origin_x == 0.0 && ch.origin_y == 0.0 {
        (ch.raw_x, ch.raw_y)
    } else {
        (ch.origin_x, ch.origin_y)
    }
}

fn median_f32(xs: &[f32]) -> f32 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f32> = xs.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

fn median_abs_deviation(xs: &[f32], med: f32) -> f32 {
    let deviations: Vec<f32> = xs.iter().map(|x| (x - med).abs()).collect();
    median_f32(&deviations)
}

/// Industry-standard line clustering for horizontal text.
///
/// Algorithm (aligned with the conventions used by pdfminer.six, PDFBox,
/// and MuPDF):
///   1. Estimate the page's baseline angle θ from the median of each
///      glyph's `rotation_degrees` (directly read from the PDF text matrix
///      via pdf_oxide — this is the true skew, not an estimate from
///      geometry). Fallback to 0 when the signal is inconsistent.
///   2. Project each char's baseline point onto (along-line, perpendicular)
///      axes. For axis-aligned pages this is the identity.
///   3. Sort by perpendicular (`y_proj`) descending — PDF y-up convention
///      means the *top* of the page has the largest y. This is the
///      top-to-bottom reading order that every PDF text extractor uses.
///   4. Cluster into lines by distance to the first baseline of the line,
///      with a tolerance of `LINE_CLUSTER_TOLERANCE · font_size`. Comparing
///      with the previous char instead would chain two lines together
///      wherever another column has baselines in between, and scramble them.
///   5. Within each line, sort by along-line (`x_proj`) ascending (LTR).
///      RTL reversal happens later in `ordered_chars_for_span` once the
///      script is known.
fn order_horizontal_chars_by_line<'a>(chars: &[&'a RawChar]) -> Vec<&'a RawChar> {
    if chars.is_empty() {
        return Vec::new();
    }

    // 1. Estimate skew angle from the actual per-glyph text-matrix rotation.
    let theta = estimate_line_angle_radians(chars);

    // 2. Project every char into the skew-corrected frame.
    //    Keep the &RawChar alongside so we don't have to recompute later.
    let mut projected: Vec<(f32, f32, &RawChar)> = chars
        .iter()
        .map(|&ch| {
            let (bx, by) = baseline_point(ch);
            let (xp, yp) = project_baseline(bx, by, theta);
            (xp, yp, ch)
        })
        .collect();

    // 3. Sort by y_proj DESCENDING (top-of-page first). Tiebreak on x_proj
    //    ascending so deterministic ordering within a line at this stage
    //    (re-sorted per-line in step 5 anyway).
    projected.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal))
    });

    // 4. Cluster into lines around the first baseline of each.
    let mut lines: Vec<Vec<(f32, f32, &RawChar)>> = Vec::new();
    for item in projected {
        let (_, yp, ch) = item;
        match lines.last_mut() {
            Some(line)
                if {
                    // The larger font decides, so that a small subscript next to
                    // body text still joins its line.
                    let (_, first_y, first) = line[0];
                    let font = ch.font_size.max(first.font_size).max(1.0);
                    first_y - yp <= font * LINE_CLUSTER_TOLERANCE
                } =>
            {
                line.push(item)
            }
            _ => lines.push(vec![item]),
        }
    }

    // 5. Within each line, sort by x_proj ascending (LTR). The skew-corrected
    //    axis means "along-the-line" order, which is the natural reading
    //    direction regardless of page skew.
    for line in &mut lines {
        line.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    }

    lines
        .into_iter()
        .flat_map(|line| line.into_iter().map(|(_, _, c)| c))
        .collect()
}
