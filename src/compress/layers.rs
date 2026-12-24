//! Splits a scanned page into what it is made of: ink on paper.
//!
//! A scan stores a page of text as a photograph, and a photograph spends most
//! of its bytes on the edges of letters. Layering stores them apart:
//!
//! - the **ink**, a one-bit mask at full resolution, coded without loss: it is
//!   what keeps the text sharp;
//! - the **colours of the ink** and the **paper**, two small images: colours
//!   change slowly, so they need few pixels;
//! - **patches**, for the parts of the page that are not ink on paper.
//!
//! Nothing here recognizes letters: the shapes are the scanned ones. The
//! result is then painted and compared with the scan, zone by zone. A zone
//! that differs is a photograph, a seal, a texture: it is stored as an
//! ordinary image on top of the layers. When too much of the page is like
//! that, the page is not layered at all.

use super::average::{average_ink, average_paper};
use super::bitmap::Bitmap;
use super::compare::{Painted, differing_zones};
use super::ink::{contrast_with_paper, find_ink};
use super::jpeg::{self, Colors};
use super::overprint::{Overprint, find_overprint};
use super::pale::add_pale_ink;
use super::raster::{Plane, Raster};
use super::rectangles::{Zones, rectangles};
use super::scan::ScanCells;
use super::settle::settle;
use super::specks::leave_faint_specks;

/// How finely the layers are stored.
#[derive(Debug, Clone, Copy)]
pub(super) struct LayerSettings {
    pub(super) paper_dpi: f64,
    pub(super) color_dpi: f64,
    pub(super) layer_quality: u8,
    /// Difference of shade the ink may show, out of 255.
    pub(super) ink_tolerance: f64,
    pub(super) patch_dpi: f64,
    pub(super) patch_quality: u8,
}

/// A small image, stretched over the whole page or over a part of it.
#[derive(Debug, Clone)]
pub(super) struct SmallImage {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) jpeg: Vec<u8>,
}

/// A part of the page kept as an ordinary image, in fractions of the page
/// from its top left corner.
#[derive(Debug, Clone)]
pub(super) struct Patch {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) image: SmallImage,
}

#[derive(Debug, Clone)]
pub(super) struct Layers {
    pub(super) paper: SmallImage,
    pub(super) ink_colors: SmallImage,
    pub(super) patches: Vec<Patch>,
}

/// What a page is made of. It depends on nothing but the page, so that layers
/// can be stored in several levels of detail without looking for it again.
pub(super) struct Analysis {
    pub(super) ink: Bitmap,
    pub(super) overprint: Option<Overprint>,
    contrast: Plane,
    /// The ink and its soft edges, which stay out of the paper.
    near_ink: Bitmap,
    scan: ScanCells,
}

impl Analysis {
    /// Look for the ink of a page scanned at `dpi`.
    pub(super) fn new(page: &Raster, dpi: f64) -> Self {
        let contrast = contrast_with_paper(page, dpi);
        let (ink, limits) = find_ink(&contrast, dpi);
        let mut ink = ink.despeckled();
        leave_faint_specks(&mut ink, &contrast, dpi);
        settle(&mut ink, &contrast, &limits);
        add_pale_ink(&mut ink, &contrast, &limits, dpi);
        let overprint = find_overprint(page, &contrast, &ink, dpi);
        let apart = overprint.as_ref().map(|over| &over.text);
        Self {
            near_ink: ink.dilated(scaled(2.0, dpi)),
            scan: ScanCells::new(page, dpi, &ink, apart),
            contrast,
            ink,
            overprint,
        }
    }

    /// Layer the page that was analysed. `None` when it is not ink on paper.
    pub(super) fn layers(
        &self,
        page: &Raster,
        dpi: f64,
        settings: &LayerSettings,
    ) -> Option<Layers> {
        let over = self.overprint.as_ref();
        let apart = over.map(|over| over.edges.as_ref().unwrap_or(&over.text));
        let paper = average_paper(page, &self.near_ink, settings.paper_dpi / dpi);
        let scale = settings.color_dpi / dpi;
        let ink_colors = average_ink(page, &self.contrast, &self.ink, apart, scale);

        let (paper, painted_paper) = store(&paper, settings.layer_quality, Colors::Halved)?;
        let (ink_colors, painted_colors) =
            store(&ink_colors, settings.layer_quality, Colors::Full)?;
        let painted = Painted {
            paper: &painted_paper,
            colors: &painted_colors,
            ink: &self.ink,
            apart: over.map(|over| (&over.text, &over.color[..])),
            ink_tolerance: settings.ink_tolerance,
        };
        let differing = differing_zones(page, &self.scan, &painted);
        Some(Layers {
            paper,
            ink_colors,
            patches: patches(page, dpi, &differing, settings)?,
        })
    }
}

/// The contrast of the pixels of row `y` of a page with its paper.
pub(super) fn contrast_row(contrast: &Plane, y: usize) -> &[u8] {
    &contrast.values[y * contrast.width..][..contrast.width]
}

/// A length given in pixels at 200 dpi, at another resolution.
pub(super) fn scaled(pixels: f64, dpi: f64) -> usize {
    (pixels * dpi / 200.0).round().max(1.0) as usize
}

/// Compress a layer, and read it back as a viewer will.
fn store(layer: &Raster, quality: u8, colors: Colors) -> Option<(SmallImage, Raster)> {
    let jpeg = jpeg::encode(layer, quality, colors)?;
    let painted = jpeg::decode(&jpeg, layer.width * layer.height)?;
    let small = SmallImage {
        width: layer.width,
        height: layer.height,
        jpeg,
    };
    (painted.channels == layer.channels).then_some((small, painted))
}

/// Cut the differing zones out of the page, as few rectangles as possible.
fn patches(page: &Raster, dpi: f64, zones: &Zones, settings: &LayerSettings) -> Option<Vec<Patch>> {
    /// Beyond this share of the page, layers are the wrong tool.
    const MAX_SHARE: f64 = 0.4;
    const MAX_PATCHES: usize = 64;
    let rectangles = rectangles(zones);
    let area: usize = rectangles.iter().map(|r| r.width * r.height).sum();
    if rectangles.len() > MAX_PATCHES
        || area as f64 > MAX_SHARE * (zones.columns * zones.rows) as f64
    {
        return None;
    }
    let scale = (settings.patch_dpi / dpi).min(1.0);
    rectangles
        .iter()
        .map(|zone| {
            let (x, y) = (zone.x * zones.size, zone.y * zones.size);
            let width = (zone.width * zones.size).min(page.width - x);
            let height = (zone.height * zones.size).min(page.height - y);
            let target = |size: usize| ((size as f64 * scale).round() as usize).max(1);
            let part = page
                .crop(x, y, width, height)
                .reduce(target(width), target(height));
            Some(Patch {
                x: x as f64 / page.width as f64,
                y: y as f64 / page.height as f64,
                width: width as f64 / page.width as f64,
                height: height as f64 / page.height as f64,
                image: SmallImage {
                    width: part.width,
                    height: part.height,
                    jpeg: jpeg::encode(&part, settings.patch_quality, Colors::Halved)?,
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: LayerSettings = LayerSettings {
        paper_dpi: 75.0,
        color_dpi: 40.0,
        layer_quality: 45,
        ink_tolerance: 7.0,
        patch_dpi: 150.0,
        patch_quality: 70,
    };

    /// Lines of small strokes on slightly shaded paper.
    fn text_page() -> Raster {
        let (width, height) = (800, 1000);
        let samples = (0..height)
            .flat_map(|y| {
                (0..width).flat_map(move |x| {
                    let in_text = (80..720).contains(&x) && y % 40 < 18 && y > 60;
                    let stroke = in_text && (x / 3 + y % 40 / 9) % 4 == 0;
                    let shade = 250 - (y / 60) as u8;
                    if stroke {
                        [30, 34, 60]
                    } else {
                        [shade, shade, shade - 6]
                    }
                })
            })
            .collect();
        Raster {
            width,
            height,
            channels: 3,
            samples,
        }
    }

    /// What a page is made of, with its layers.
    fn split(page: &Raster, dpi: f64) -> Option<(Analysis, Layers)> {
        let parts = Analysis::new(page, dpi);
        let layers = parts.layers(page, dpi, &SETTINGS)?;
        Some((parts, layers))
    }

    #[test]
    fn text_becomes_ink_and_nothing_else() {
        let page = text_page();
        let (parts, layers) = split(&page, 200.0).unwrap();
        assert!(layers.patches.is_empty(), "{:?}", layers.patches.len());
        assert!(parts.overprint.is_none());
        let ink = parts.ink.to_pixels();
        let wrong = (0..page.width * page.height)
            .filter(|&i| (page.samples[i * 3] < 100) != (ink[i] == 1))
            .count();
        assert_eq!(wrong, 0);
    }

    #[test]
    fn a_photograph_in_the_text_is_kept_as_an_image() {
        let mut page = text_page();
        for y in 400..640 {
            for x in 200..500 {
                let i = (y * page.width + x) * 3;
                let value = 128.0 + 90.0 * ((x as f64 / 9.0).sin() * (y as f64 / 7.0).cos());
                page.samples[i..i + 3].copy_from_slice(&[value as u8, 120, 255 - value as u8]);
            }
        }
        let (_, layers) = split(&page, 200.0).unwrap();
        assert_eq!(layers.patches.len(), 1);
        let patch = &layers.patches[0];
        assert!(
            patch.x <= 0.25 && patch.x + patch.width >= 0.625,
            "{patch:?}"
        );
        assert!(
            patch.y <= 0.4 && patch.y + patch.height >= 0.64,
            "{patch:?}"
        );
    }

    #[test]
    fn a_full_page_photograph_is_not_layered() {
        let mut page = text_page();
        for (i, value) in page.samples.iter_mut().enumerate() {
            let (x, y) = ((i / 3 % 800) as f64, (i / 3 / 800) as f64);
            *value = (128.0 + 100.0 * (x / 1.9).sin() * (y / 2.3).cos()) as u8;
        }
        assert!(split(&page, 200.0).is_none());
    }

    #[test]
    fn the_grain_of_a_gray_page_is_hardly_ever_ink() {
        let mut page = text_page();
        let mut noise = 1u32;
        for (i, pixel) in page.samples.chunks_exact_mut(3).enumerate() {
            // Streaks, and noise with a standard deviation of 9: what the
            // scan of a gray page shows.
            let mut draw = || {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (noise >> 24) as i32 % 19 - 9
            };
            let streak = (i % 800 / 10 % 3) as i32 * 6 - 6;
            let grain = streak + draw() + draw() + draw();
            let paper = if pixel[0] > 100 { 170 } else { 35 };
            pixel.fill((paper + grain).clamp(0, 255) as u8);
        }
        let contrast = contrast_with_paper(&page, 200.0);
        let mut ink = find_ink(&contrast, 200.0).0.despeckled();
        leave_faint_specks(&mut ink, &contrast, 200.0);
        let ink = ink.to_pixels();
        let text = text_page();
        let wrong = (0..page.width * page.height)
            .filter(|&i| (text.samples[i * 3] < 100) != (ink[i] == 1))
            .count();
        assert!(wrong < page.width * page.height / 40, "{wrong}");
    }

    #[test]
    fn pale_grain_goes_and_dark_dots_stay() {
        let mut page = text_page();
        let dot = |page: &mut Raster, x: usize, y: usize, value: u8| {
            for i in [0, 1, page.width, page.width + 1] {
                let i = (y * page.width + x + i) * 3;
                page.samples[i..i + 3].fill(value);
            }
        };
        dot(&mut page, 40, 30, 195);
        dot(&mut page, 60, 30, 40);
        let ink = Analysis::new(&page, 200.0).ink.to_pixels();
        assert_eq!(ink[30 * page.width + 40], 0);
        assert_eq!(ink[30 * page.width + 60], 1);
    }

    #[test]
    fn a_pale_stamp_holds_no_dark_text() {
        let mut page = text_page();
        for y in 200..420 {
            for x in 0..page.width {
                let i = (y * page.width + x) * 3;
                let color = match (x + y) % 40 {
                    0 | 9 => [215, 220, 228],
                    1..9 => [150, 190, 235],
                    _ => [250, 250, 244],
                };
                page.samples[i..i + 3].copy_from_slice(&color);
            }
        }
        let overprint = Analysis::new(&page, 200.0).overprint;
        let in_stamp = |over: &Bitmap| over.to_pixels()[210 * 800..410 * 800].contains(&1);
        assert!(!overprint.is_some_and(|over| in_stamp(&over.text)));
    }

    #[test]
    fn dark_text_across_a_stamp_keeps_its_colour() {
        let mut page = text_page();
        for y in 200..420 {
            for x in 300..560 {
                let i = (y * page.width + x) * 3;
                if page.samples[i] > 100 && (x + y) % 40 < 26 {
                    page.samples[i..i + 3].copy_from_slice(&[210, 60, 80]);
                }
            }
        }
        let over = Analysis::new(&page, 200.0).overprint.unwrap();
        assert!(over.text.count() > 500);
        assert!(over.color.iter().all(|&c| c < 90), "{:?}", over.color);
    }

    /// The page, with a stamp of upright bars as light as asked for under the
    /// text.
    fn stamped_page(gray: u8) -> Raster {
        let mut page = text_page();
        for y in 200..600 {
            for x in 300..560 {
                let i = (y * page.width + x) * 3;
                if page.samples[i] > 100 && x % 13 < 7 {
                    page.samples[i..i + 3].fill(gray);
                }
            }
        }
        page
    }

    #[test]
    fn dark_text_across_a_gray_stamp_keeps_its_shade() {
        for gray in [150, 175, 195] {
            let page = stamped_page(gray);
            let over = Analysis::new(&page, 200.0).overprint.unwrap();
            assert!(over.text.count() > 500, "{gray}");
            assert!(over.color.iter().all(|&c| c < 90), "{:?}", over.color);
            assert!(over.edges.is_some());
        }
    }

    #[test]
    fn dark_text_across_the_thin_strokes_of_a_stamp_keeps_its_shade() {
        let mut page = stamped_page(185);
        let small = 700..800;
        for y in small.clone() {
            for x in 300..560 {
                let i = (y * page.width + x) * 3;
                if page.samples[i] > 100 && x % 9 == 0 {
                    page.samples[i..i + 3].fill(185);
                }
            }
        }
        let parts = Analysis::new(&page, 200.0);
        let text = parts.overprint.unwrap().text.to_pixels();
        let letters: Vec<usize> = small
            .flat_map(|y| (310..550).map(move |x| y * page.width + x))
            .filter(|&i| page.samples[i * 3] < 100)
            .collect();
        let mixed = letters.iter().filter(|&&i| text[i] == 0).count();
        // Some letters stand between two strokes.
        assert!(mixed * 10 < letters.len(), "{mixed} of {}", letters.len());
    }

    #[test]
    fn a_gray_stamp_is_not_darkened_by_the_text_across_it() {
        let page = stamped_page(175);
        let (parts, layers) = split(&page, 200.0).unwrap();
        let (colors, painted) = (&layers.ink_colors, parts.overprint.unwrap());
        let ink = parts.ink.to_pixels();
        let text = painted.text.to_pixels();
        let stored = jpeg::decode(&colors.jpeg, colors.width * colors.height).unwrap();
        for y in 210..590 {
            for x in (300..560).filter(|x| x % 13 == 3) {
                let i = y * page.width + x;
                if page.samples[i * 3] == 175 && text[i] == 0 {
                    assert_eq!(ink[i], 1, "{x} {y}");
                    let at = y * colors.height / page.height * colors.width
                        + x * colors.width / page.width;
                    let shade = stored.samples[at * stored.channels];
                    assert!((145..=205).contains(&shade), "{x} {y} {shade}");
                }
            }
        }
    }

    #[test]
    fn pages_of_any_size_and_look_are_split() {
        for (width, height) in [(1, 1), (1, 70), (65, 2), (63, 64), (17, 129)] {
            for channels in [1, 3] {
                for dpi in [30.0, 300.0, 2000.0] {
                    let samples = (0..width * height * channels).map(|i| (i * i / 3) as u8);
                    let page = Raster {
                        width,
                        height,
                        channels,
                        samples: samples.collect(),
                    };
                    if let Some((parts, _)) = split(&page, dpi) {
                        assert_eq!((parts.ink.width(), parts.ink.height()), (width, height));
                    }
                }
            }
        }
    }
}
