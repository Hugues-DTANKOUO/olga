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

use super::jbig2::Bitmap;
use super::jpeg::{self, Colors};
use super::raster::{Plane, Raster, Stretched};

/// How finely the layers are stored.
#[derive(Debug, Clone, Copy)]
pub(super) struct LayerSettings {
    pub(super) paper_dpi: f64,
    pub(super) color_dpi: f64,
    pub(super) layer_quality: u8,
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
    pub(super) ink: Bitmap,
    pub(super) ink_colors: SmallImage,
    /// Dark text over a coloured stamp, and its colour. The colours of the
    /// ink are too coarse to tell the two apart.
    pub(super) overprint: Option<(Bitmap, Vec<u8>)>,
    pub(super) patches: Vec<Patch>,
}

/// Layer a page scanned at `dpi`. `None` when it is not ink on paper.
pub(super) fn split(page: &Raster, dpi: f64, settings: &LayerSettings) -> Option<Layers> {
    let luma = page.luma();
    let contrast = contrast_with_paper(page, dpi);
    let ink = find_ink(&contrast, dpi).despeckled();
    let overprint = find_overprint(page, &luma, &contrast, &ink, dpi);

    // Letters have soft edges: keep their surroundings out of the paper.
    let near_ink = Plane {
        width: page.width,
        height: page.height,
        values: ink.pixels.clone(),
    }
    .maximum(scaled(2.0, dpi));
    let scale = settings.paper_dpi / dpi;
    let paper = average(page, scale, 255, |i| 1 - near_ink.values[i]);
    let scale = settings.color_dpi / dpi;
    let ink_colors = average(page, scale, 0, |i| {
        let over = overprint.as_ref().is_some_and(|(o, _)| o.pixels[i] == 1);
        if ink.pixels[i] == 1 && !over {
            ink_weight(contrast.values[i])
        } else {
            0
        }
    });

    let (paper, painted_paper) = store(&paper, settings.layer_quality, Colors::Halved)?;
    let (ink_colors, painted_colors) = store(&ink_colors, settings.layer_quality, Colors::Full)?;
    let mut layers = Layers {
        paper,
        ink,
        ink_colors,
        overprint,
        patches: Vec::new(),
    };
    let differing = differing_zones(page, dpi, &layers, &painted_paper, &painted_colors);
    layers.patches = patches(page, dpi, &differing, settings)?;
    Some(layers)
}

/// How much a pixel tells about the colour of its ink: the heart of a stroke
/// shows it, its edges are mixed with paper.
fn ink_weight(contrast: u8) -> u8 {
    let contrast = u32::from(contrast);
    (contrast * contrast * contrast / (255 * 255)).max(1) as u8
}

/// A length given in pixels at 200 dpi, at another resolution.
fn scaled(pixels: f64, dpi: f64) -> usize {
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

/// How much each pixel stands out from the paper around it.
///
/// The paper is what is lightest nearby. Following it locally is what lets
/// faint text on a clean page and dark text in a shadow both stand out.
fn contrast_with_paper(page: &Raster, dpi: f64) -> Plane {
    /// Below this the paper is so dark that contrast means nothing.
    const DARKEST_PAPER: u32 = 60;
    let mut contrast = page.darkest_channel();
    let paper = contrast
        .block_average(scaled(3.0, dpi))
        .median()
        .maximum(4)
        .blur(3)
        .blur(3);
    let paper = Stretched::new(
        &paper.values,
        (paper.width, paper.height),
        1,
        (page.width, page.height),
    );
    let mut paper_row = vec![0; page.width];
    for (y, row) in contrast.values.chunks_exact_mut(page.width).enumerate() {
        paper.row(y, &mut paper_row);
        for (value, &paper) in row.iter_mut().zip(&paper_row) {
            let darker = u32::from(paper.saturating_sub(*value));
            *value = (darker * 255 / u32::from(paper).max(DARKEST_PAPER)).min(255) as u8;
        }
    }
    contrast
}

/// Ink stands out clearly from the paper, compared with the ink around it:
/// the edge of a black letter is as dark as the heart of a pale one.
fn find_ink(contrast: &Plane, dpi: f64) -> Bitmap {
    /// Where nothing reaches this contrast there is no ink.
    const FAINTEST_INK: u8 = 42;
    /// Contrasts an edge may be cut at.
    const EDGES: (u8, u8) = (20, 90);
    let step = scaled(3.0, dpi);
    let strongest = contrast.block_maximum(step).maximum(1);
    let threshold: Vec<u8> = strongest
        .values
        .iter()
        .map(|&strongest| match strongest {
            0..FAINTEST_INK => u8::MAX,
            _ => ((u32::from(strongest) * 42 / 100) as u8).clamp(EDGES.0, EDGES.1),
        })
        .collect();
    let pixels = contrast
        .values
        .chunks_exact(contrast.width)
        .enumerate()
        .flat_map(|(y, row)| {
            let threshold = &threshold[y / step * strongest.width..];
            row.chunks(step)
                .zip(threshold)
                .flat_map(|(block, &threshold)| block.iter().map(move |&c| u8::from(c > threshold)))
        })
        .collect();
    Bitmap {
        width: contrast.width,
        height: contrast.height,
        pixels,
    }
}

/// Find neutral dark text that crosses lighter or coloured ink.
fn find_overprint(
    page: &Raster,
    luma: &[u8],
    contrast: &Plane,
    ink: &Bitmap,
    dpi: f64,
) -> Option<(Bitmap, Vec<u8>)> {
    const DARK: u8 = 125;
    const LIGHT: u8 = 135;
    const COLORED: u8 = 55;
    let saturation = |i: usize| match page.channels {
        1 => 0,
        _ => {
            let p = &page.samples[i * 3..i * 3 + 3];
            p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2])
        }
    };
    let plane = |test: &dyn Fn(usize) -> bool| Plane {
        width: page.width,
        height: page.height,
        values: (0..luma.len())
            .map(|i| {
                if ink.pixels[i] == 1 && test(i) {
                    255
                } else {
                    0
                }
            })
            .collect(),
    };
    let is_dark = |i: usize| luma[i] < DARK && saturation(i) <= COLORED;
    let stamp = plane(&|i| !is_dark(i) && (saturation(i) > COLORED || luma[i] > LIGHT));
    let stamped = stamp.values.iter().filter(|&&v| v == 255).count();
    // A stamp is a few square centimetres of it, not the edges of letters.
    if stamped < (dpi * dpi / 20.0) as usize {
        return None;
    }
    let near_stamp = stamp.blur(scaled(9.0, dpi));
    let dark = plane(&|i| is_dark(i) && near_stamp.values[i] > 76);
    // Dark specks inside a stamp are its own texture.
    let dense = dark.blur(scaled(2.0, dpi));

    let mut color = vec![0u64; page.channels];
    let mut weights = 0;
    let mut count = 0;
    let pixels: Vec<u8> = (0..luma.len())
        .map(|i| {
            let over = dark.values[i] == 255 && dense.values[i] > 30;
            if over {
                count += 1;
                let weight = u64::from(ink_weight(contrast.values[i]));
                weights += weight;
                let samples = &page.samples[i * page.channels..];
                for (sum, &sample) in color.iter_mut().zip(samples) {
                    *sum += u64::from(sample) * weight;
                }
            }
            u8::from(over)
        })
        .collect();
    let bitmap = Bitmap {
        width: page.width,
        height: page.height,
        pixels,
    };
    (count > 60).then(|| {
        let color = color.iter().map(|sum| (sum / weights) as u8).collect();
        (bitmap, color)
    })
}

/// Shrink the page, counting each pixel as much as `weight` says.
///
/// Where nothing counts, the colour is free: it continues its surroundings,
/// which costs nothing to code and leaves no halo.
fn average(page: &Raster, scale: f64, empty: u8, weight: impl Fn(usize) -> u8) -> Raster {
    let channels = page.channels;
    let target = |size: usize| ((size as f64 * scale).round() as usize).clamp(1, size);
    let (width, height) = (target(page.width), target(page.height));
    let columns: Vec<usize> = (0..page.width).map(|x| x * width / page.width).collect();
    let mut sums = vec![0u32; width * height * channels];
    let mut weights = vec![0u32; width * height];
    for y in 0..page.height {
        let line = y * height / page.height * width;
        for (x, &column) in columns.iter().enumerate() {
            let i = y * page.width + x;
            let weight = u32::from(weight(i));
            if weight > 0 {
                let cell = line + column;
                weights[cell] += weight;
                for channel in 0..channels {
                    sums[cell * channels + channel] +=
                        u32::from(page.samples[i * channels + channel]) * weight;
                }
            }
        }
    }
    let mut cells: Vec<Option<[u8; 3]>> = weights
        .iter()
        .enumerate()
        .map(|(cell, &weight)| {
            (weight > 0).then(|| {
                let mut color = [0; 3];
                for (channel, value) in color.iter_mut().take(channels).enumerate() {
                    *value = ((sums[cell * channels + channel] + weight / 2) / weight) as u8;
                }
                color
            })
        })
        .collect();
    fill_holes(&mut cells, width, height);
    Raster {
        width,
        height,
        channels,
        samples: cells
            .iter()
            .flat_map(|cell| cell.unwrap_or([empty; 3]).into_iter().take(channels))
            .collect(),
    }
}

/// Fill the empty cells from a half-size version of the image, itself filled
/// the same way.
fn fill_holes(cells: &mut [Option<[u8; 3]>], width: usize, height: usize) {
    if width * height <= 1 || cells.iter().all(Option::is_some) {
        return;
    }
    let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
    let mut half = Vec::with_capacity(half_width * half_height);
    for y in 0..half_height {
        for x in 0..half_width {
            let mut sum = [0u32; 3];
            let mut count = 0;
            for cy in y * 2..(y * 2 + 2).min(height) {
                for cell in &cells[cy * width + x * 2..cy * width + (x * 2 + 2).min(width)] {
                    if let Some(color) = cell {
                        count += 1;
                        for (sum, &value) in sum.iter_mut().zip(color) {
                            *sum += u32::from(value);
                        }
                    }
                }
            }
            half.push((count > 0).then(|| sum.map(|s| (s / count) as u8)));
        }
    }
    fill_holes(&mut half, half_width, half_height);
    let filled: Vec<u8> = half.iter().flat_map(|c| c.unwrap_or_default()).collect();
    if half.iter().any(Option::is_none) {
        return;
    }
    let smooth = Stretched::new(&filled, (half_width, half_height), 3, (width, height));
    let mut row = vec![0; width * 3];
    for (y, line) in cells.chunks_exact_mut(width).enumerate() {
        smooth.row(y, &mut row);
        for (cell, color) in line.iter_mut().zip(row.chunks_exact(3)) {
            cell.get_or_insert([color[0], color[1], color[2]]);
        }
    }
}

/// A grid of page zones that do not look like the scan.
struct Zones {
    /// Side of a zone, in pixels of the page.
    size: usize,
    columns: usize,
    rows: usize,
    differ: Vec<bool>,
}

/// Sums over the cells of a zone.
#[derive(Debug, Clone, Copy, Default)]
struct ZoneSums {
    count: f64,
    /// Squared differences between the layers and the scan.
    differences: f64,
    /// Variances of the scan inside each cell.
    contrast: f64,
}

/// Paint the layers and compare them with the scan.
///
/// The comparison uses the average of small cells, about the detail one sees
/// at reading distance: the exact softness of a letter's edge does not
/// matter, a missing or altered line does.
fn differing_zones(
    page: &Raster,
    dpi: f64,
    layers: &Layers,
    paper: &Raster,
    colors: &Raster,
) -> Zones {
    /// Cells on the side of a zone.
    const ZONE: usize = 8;
    /// Root mean square difference a uniform zone may show, out of 255.
    const TOLERANCE: f64 = 7.0;
    /// Share of the contrast inside the cells that may be added to it:
    /// differences show less along the edges of letters than on blank paper.
    /// Photographs, which change slowly, get next to nothing from it.
    const MASKING: f64 = 0.3;
    let channels = page.channels;
    let cell = scaled(4.0, dpi);
    let size = cell * ZONE;
    let (columns, rows) = (page.width.div_ceil(size), page.height.div_ceil(size));
    let cell_columns = page.width.div_ceil(cell);

    let area = (page.width, page.height);
    let paper = Stretched::new(&paper.samples, (paper.width, paper.height), channels, area);
    let colors = Stretched::new(
        &colors.samples,
        (colors.width, colors.height),
        channels,
        area,
    );
    let mut paper_row = vec![0u8; page.width * channels];
    let mut color_row = paper_row.clone();
    let mut sums = vec![0i32; cell_columns * channels];
    let mut scan_sums = vec![(0i32, 0i32); cell_columns * channels];
    let mut zones = vec![ZoneSums::default(); columns * rows];

    for y in 0..page.height {
        paper.row(y, &mut paper_row);
        colors.row(y, &mut color_row);
        for x in 0..page.width {
            let i = y * page.width + x;
            let over = match &layers.overprint {
                Some((bitmap, color)) if bitmap.pixels[i] == 1 => Some(color),
                _ => None,
            };
            for channel in 0..channels {
                let painted = match over {
                    Some(color) => color[channel],
                    None if layers.ink.pixels[i] == 1 => color_row[x * channels + channel],
                    None => paper_row[x * channels + channel],
                };
                let scanned = i32::from(page.samples[i * channels + channel]);
                let cell = x / cell * channels + channel;
                sums[cell] += i32::from(painted) - scanned;
                scan_sums[cell].0 += scanned;
                scan_sums[cell].1 += scanned * scanned;
            }
        }
        if (y + 1) % cell == 0 || y + 1 == page.height {
            let lines = y % cell + 1;
            for (i, (sum, scan_sum)) in sums.iter_mut().zip(&mut scan_sums).enumerate() {
                let x = i / channels;
                let pixels = (lines * cell.min(page.width - x * cell)) as f64;
                let difference = f64::from(std::mem::take(sum)) / pixels;
                let (values, squares) = std::mem::take(scan_sum);
                let mean = f64::from(values) / pixels;
                let zone = &mut zones[y / size * columns + x / ZONE];
                zone.count += 1.0;
                zone.differences += difference * difference;
                zone.contrast += (f64::from(squares) / pixels - mean * mean).max(0.0);
            }
        }
    }
    let differ = zones
        .iter()
        .map(|zone| {
            let allowed = TOLERANCE * TOLERANCE * zone.count + MASKING * MASKING * zone.contrast;
            zone.differences > allowed
        })
        .collect();
    Zones {
        size,
        columns,
        rows,
        differ,
    }
}

/// Cut the differing zones out of the page, as few rectangles as possible.
fn patches(page: &Raster, dpi: f64, zones: &Zones, settings: &LayerSettings) -> Option<Vec<Patch>> {
    /// Beyond this share of the page, layers are the wrong tool.
    const MAX_SHARE: f64 = 0.4;
    const MAX_PATCHES: usize = 24;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rectangle {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl Rectangle {
    /// Whether the two overlap or touch.
    fn meets(&self, other: &Self) -> bool {
        self.x <= other.x + other.width
            && other.x <= self.x + self.width
            && self.y <= other.y + other.height
            && other.y <= self.y + self.height
    }

    fn union(&self, other: &Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }
}

/// Cover the differing zones with rectangles that do not meet.
fn rectangles(zones: &Zones) -> Vec<Rectangle> {
    let mut rectangles: Vec<Rectangle> = Vec::new();
    for (i, _) in zones.differ.iter().enumerate().filter(|(_, d)| **d) {
        let mut rectangle = Rectangle {
            x: i % zones.columns,
            y: i / zones.columns,
            width: 1,
            height: 1,
        };
        // Growing may reach others: repeat until it does not.
        while let Some(met) = rectangles.iter().position(|r| r.meets(&rectangle)) {
            rectangle = rectangle.union(&rectangles.swap_remove(met));
        }
        rectangles.push(rectangle);
    }
    rectangles.sort_by_key(|r| (r.y, r.x));
    rectangles
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: LayerSettings = LayerSettings {
        paper_dpi: 75.0,
        color_dpi: 40.0,
        layer_quality: 45,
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

    #[test]
    fn text_becomes_ink_and_nothing_else() {
        let page = text_page();
        let layers = split(&page, 200.0, &SETTINGS).unwrap();
        assert!(layers.patches.is_empty(), "{:?}", layers.patches.len());
        assert!(layers.overprint.is_none());
        let wrong = (0..page.width * page.height)
            .filter(|&i| (page.samples[i * 3] < 100) != (layers.ink.pixels[i] == 1))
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
        let layers = split(&page, 200.0, &SETTINGS).unwrap();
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
        assert!(split(&page, 200.0, &SETTINGS).is_none());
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
        let (over, color) = split(&page, 200.0, &SETTINGS).unwrap().overprint.unwrap();
        assert!(over.pixels.iter().filter(|&&p| p == 1).count() > 500);
        assert!(color.iter().all(|&c| c < 90), "{color:?}");
    }

    #[test]
    fn rectangles_that_touch_become_one() {
        let zones = |rows: &[&str]| Zones {
            size: 1,
            columns: rows[0].len(),
            rows: rows.len(),
            differ: rows.concat().bytes().map(|b| b == b'#').collect(),
        };
        let found = rectangles(&zones(&["#....", ".#...", "....#"]));
        assert_eq!(
            found,
            [
                Rectangle {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2
                },
                Rectangle {
                    x: 4,
                    y: 2,
                    width: 1,
                    height: 1
                },
            ]
        );
        assert!(rectangles(&zones(&["...", "..."])).is_empty());
    }
}
