//! Puts a JPEG file together.

use super::super::raster::Raster;
use super::Colors;
use super::huffman::BitWriter;
use super::layout::{Layout, Part};
use super::planes::Planes;
use super::quantize::{Quantizer, steps};
use super::scans::{Component, Writer};
use super::transform::{TILE, transform};

/// Encode an image, gray or RGB. `None` when JPEG cannot describe it.
pub(super) fn encode(image: &Raster, quality: u8, colors: Colors) -> Option<Vec<u8>> {
    let side = |size: usize| u16::try_from(size).ok().filter(|&size| size > 0);
    let (width, height) = (side(image.width)?, side(image.height)?);
    let length = image.width.checked_mul(image.height)?;
    if !matches!(image.channels, 1 | 3)
        || image.samples.len() != length.checked_mul(image.channels)?
    {
        return None;
    }
    let steps = steps(quality);
    let components = analyze(image, colors, &Quantizer::new(&steps));
    let layout = Layout::smallest(&components);

    let mut out = Vec::with_capacity(4096);
    out.extend([0xFF, 0xD8]);
    segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0", &mut out);

    let is_wide = steps.iter().any(|&step| step > 255);
    let mut table = vec![u8::from(is_wide) << 4];
    for step in steps {
        let bytes = step.to_be_bytes();
        table.extend(&bytes[usize::from(!is_wide)..]);
    }
    segment(0xDB, &table, &mut out);

    let mut frame = vec![8];
    frame.extend(height.to_be_bytes());
    frame.extend(width.to_be_bytes());
    frame.push(components.len() as u8);
    for name in 1..=components.len() as u8 {
        let is_finer = name == 1 && components.len() > 1 && colors == Colors::Halved;
        frame.extend([name, if is_finer { 0x22 } else { 0x11 }, 0]);
    }
    let kind = match (layout.is_progressive(), is_wide) {
        (true, _) => 0xC2,
        (false, true) => 0xC1,
        (false, false) => 0xC0,
    };
    segment(kind, &frame, &mut out);

    let mut tables = Vec::new();
    for (name, codes) in (0..).zip(&layout.averages) {
        codes.write_table(name, &mut tables);
    }
    for (name, codes) in (0x10..).zip(&layout.bands) {
        codes.write_table(name, &mut tables);
    }
    segment(0xC4, &tables, &mut out);

    let averages: Vec<_> = layout.averages.iter().map(|codes| codes.assign()).collect();
    let bands: Vec<_> = layout.bands.iter().map(|codes| codes.assign()).collect();
    for scan in &layout.scans {
        let component = &components[scan.component];
        let averages = &averages[scan.average_table];
        let bands = &bands[scan.band_table];
        let (first, last) = match scan.part {
            Part::Averages => (0, 0),
            Part::Band(first, last) => (first, last),
            Part::Blocks => (0, 63),
        };
        let name = scan.component as u8 + 1;
        let tables = (scan.average_table << 4 | scan.band_table) as u8;
        segment(0xDA, &[1, name, tables, first, last, 0], &mut out);
        let mut bits = BitWriter::new(&mut out);
        match scan.part {
            Part::Averages => component.put_averages(&mut Writer::new(averages, &mut bits)),
            Part::Band(..) => {
                component.put_band(first, last, &mut Writer::new(bands, &mut bits));
            }
            Part::Blocks => component.put_blocks(averages, bands, &mut bits),
        }
        bits.finish();
    }
    out.extend([0xFF, 0xD9]);
    Some(out)
}

/// A marker and what it announces.
fn segment(marker: u8, content: &[u8], out: &mut Vec<u8>) {
    out.extend([0xFF, marker]);
    out.extend((content.len() as u16 + 2).to_be_bytes());
    out.extend(content);
}

/// The frequencies worth keeping in each plane of an image.
fn analyze(image: &Raster, colors: Colors, quantizer: &Quantizer) -> Vec<Component> {
    let (mut planes, mut strip) = Planes::new(image, colors);
    let mut components: Vec<(usize, Component)> = (0..image.channels)
        .map(|plane| {
            let size = if plane > 0 { planes.rows } else { 8 };
            let width = image.width.div_ceil(size);
            let blocks = width * image.height.div_ceil(size);
            let component = Component {
                averages: Vec::with_capacity(blocks),
                coefficients: Vec::with_capacity(blocks),
                ends: Vec::with_capacity(blocks),
            };
            (width, component)
        })
        .collect();
    for top in (0..image.height).step_by(planes.rows) {
        planes.read(top, &mut strip);
        for ((width, component), samples) in components.iter_mut().zip(&strip.planes) {
            let rows = samples.chunks_exact(8 * strip.stride);
            // The last strip may be half empty.
            for (rows, _) in rows.zip((top..image.height).step_by(8)) {
                add_blocks(rows, strip.stride, *width, quantizer, component);
            }
        }
    }
    components
        .into_iter()
        .map(|(_, component)| component)
        .collect()
}

/// Add a row of `width` blocks to a component.
fn add_blocks(
    rows: &[i16],
    stride: usize,
    width: usize,
    quantizer: &Quantizer,
    component: &mut Component,
) {
    let mut average = component.averages.last().copied().unwrap_or(0);
    let mut after_empty = false;
    for left in (0..width).step_by(TILE) {
        let mut tile = [[0; 8 * TILE]; 8];
        for (out, row) in tile.iter_mut().zip(rows.chunks_exact(stride)) {
            out.copy_from_slice(&row[8 * left..][..8 * TILE]);
        }
        for block in transform(&mut tile).iter().take(width - left) {
            average = quantizer.average(block, average);
            component.averages.push(average);
            let start = component.coefficients.len();
            quantizer.frequencies(block, after_empty, &mut component.coefficients);
            let end = component.coefficients.len();
            component.ends.push(end as u32);
            after_empty = start == end;
        }
    }
}
