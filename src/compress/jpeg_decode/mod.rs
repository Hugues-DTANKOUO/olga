//! Decoder for plain JPEG images, fast on scanned pages.
//!
//! It reads the images that scanners and cameras write: one pass over the
//! whole image, eight bits a sample, gray or lightness and colours. It gives
//! up on anything else, and on the slightest irregularity: the general
//! decoder then decides whether a damaged image is worth showing.
//!
//! The pixels are those of libjpeg, to the last bit.

mod color;
mod header;
mod huffman;
mod picture;
mod plane;
mod scan;
#[cfg(test)]
mod tests;
mod transform;

use super::raster::Raster;
use picture::Picture;
use plane::Plane;
use scan::{Block, Bytes, Repeat};

/// Decode an image of at most `max_pixels`.
///
/// `None` when it is not for this decoder, which says nothing about the image.
pub(super) fn decode(data: &[u8], max_pixels: usize) -> Option<Raster> {
    let header = header::read(data)?;
    if header.width.checked_mul(header.height)? > max_pixels {
        return None;
    }
    let channels = header.components.len();
    let (across, down) = header.components[0].sampling;
    let units = (
        header.width.div_ceil(across * 8),
        header.height.div_ceil(down * 8),
    );
    let bytes = Bytes::read(&data[header.end..])?;
    let interval = match header.restart_interval {
        0 => units.0 * units.1,
        interval => interval,
    };
    if bytes.stops.len() != (units.0 * units.1).div_ceil(interval) {
        return None;
    }

    let mut planes = Vec::new();
    for component in &header.components {
        let tables = header.tables(component)?;
        planes.push(Plane::new(tables, component.sampling, units.0));
    }
    let size = (header.width, header.height);
    let mut picture = Picture::new(size, channels, (across, down))?;

    let slots = slots(&planes);
    let repeat = Repeat::new(slots.iter().map(|slot| &planes[slot.plane].tables));
    let mut block = Block::default();
    let mut stops = bytes.stops.iter();
    let mut bits = bytes.bits(0);
    let mut stop = *stops.next()?;
    let mut left = interval;
    for row in 0..units.1 {
        for column in 0..units.0 {
            if left == 0 {
                if !bits.ends_at(stop) {
                    return None;
                }
                bits = bytes.bits(stop);
                stop = *stops.next()?;
                left = interval;
                for plane in &mut planes {
                    plane.average = 0;
                }
            }
            left -= 1;
            // Whether there are colours: gray paper needs less work.
            let mut tinted = false;
            if let Some(repeat) = &repeat
                && repeat.skip(&mut bits)?
            {
                for (index, plane) in planes.iter_mut().enumerate() {
                    tinted |= plane.repeat(column) != 128 && index > 0;
                }
                picture.tinted.push(tinted);
                continue;
            }
            for slot in &slots {
                let plane = &mut planes[slot.plane];
                let start = slot.start + column * slot.step;
                let (average, flat) =
                    scan::read_average(&mut bits, &plane.tables, &mut plane.average)?;
                if flat {
                    tinted |= plane.fill_block(average, start) != 128 && slot.plane > 0;
                } else {
                    scan::read_details(&mut bits, &plane.tables, average, &mut block)?;
                    plane.put(&mut block, start);
                    tinted |= slot.plane > 0;
                }
            }
            picture.tinted.push(tinted);
        }
        picture.add(&mut planes, row + 1 == units.1);
    }
    bits.ends_at(stop).then_some(Raster {
        width: size.0,
        height: size.1,
        channels,
        samples: picture.samples,
    })
}

/// Where a block of the scan goes.
struct Slot {
    plane: usize,
    /// Place of its first sample in the first unit of a row.
    start: usize,
    /// Distance to the same block of the next unit.
    step: usize,
}

/// The blocks of a unit, in the order of the scan.
fn slots(planes: &[Plane<'_>]) -> Vec<Slot> {
    let mut slots = Vec::new();
    for (index, plane) in planes.iter().enumerate() {
        let (across, down) = plane.sampling;
        for y in 0..down {
            slots.extend((0..across).map(|x| Slot {
                plane: index,
                start: plane.place(x, y),
                step: plane.place(across, 0) - plane.place(0, 0),
            }));
        }
    }
    slots
}
