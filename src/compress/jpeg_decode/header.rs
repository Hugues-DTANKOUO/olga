//! What stands before the pixels of a JPEG: sizes, tables, order of the data.

use super::huffman::Table;
use super::scan::POSITIONS;

/// One of the planes an image is stored as.
#[derive(Debug, Clone, Copy)]
pub(super) struct Component {
    /// Blocks per unit of the scan, across and down.
    pub(super) sampling: (usize, usize),
    quantization: usize,
    dc: usize,
    ac: usize,
}

/// The tables needed to read the blocks of a component.
pub(super) struct Tables<'a> {
    pub(super) dc: Table,
    pub(super) ac: &'a Table,
    /// For each coefficient of the file, its quantization step and then, in
    /// the last 8 bits, its position in a block. Together, as both are needed
    /// each time. What comes after the last coefficient has a step of zero.
    pub(super) places: [u32; 256],
}

impl Tables<'_> {
    /// Quantization step of the first coefficient of a block.
    #[inline(always)]
    pub(super) fn average_step(&self) -> i32 {
        (self.places[0] >> 8) as i32
    }
}

pub(super) struct Header {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) components: Vec<Component>,
    /// Units of the scan between two restarts, 0 without restarts.
    pub(super) restart_interval: usize,
    /// The first byte after the header.
    pub(super) end: usize,
    steps: [Option<[u16; 64]>; 4],
    dc: [Option<Table>; 4],
    ac: [Option<Table>; 4],
}

/// Read everything up to the coded pixels.
///
/// `None` for whatever this decoder leaves to the general one: only plain,
/// complete and regular headers are read here.
pub(super) fn read(data: &[u8]) -> Option<Header> {
    let mut rest = data.strip_prefix(&[0xFF, 0xD8])?;
    let mut header = Header {
        width: 0,
        height: 0,
        components: Vec::new(),
        restart_interval: 0,
        end: 0,
        steps: [None; 4],
        dc: [const { None }; 4],
        ac: [const { None }; 4],
    };
    let mut ids = Vec::new();
    let (mut jfif, mut adobe) = (false, None);
    loop {
        let (&[0xFF, marker], after) = rest.split_first_chunk()? else {
            return None;
        };
        if marker == 0xFF {
            rest = &rest[1..];
            continue;
        }
        let (&length, _) = after.split_first_chunk()?;
        let length = usize::from(u16::from_be_bytes(length));
        let body = after.get(2..length)?;
        rest = &after[length..];
        match marker {
            0xC0 | 0xC1 => ids = header.read_frame(body)?,
            0xC4 => header.read_huffman(body)?,
            0xDB => header.read_steps(body)?,
            0xDD => {
                let &[high, low] = body else { return None };
                header.restart_interval = usize::from(u16::from_be_bytes([high, low]));
            }
            0xDA => {
                header.read_scan(body, &ids)?;
                header.end = data.len() - rest.len();
                // Three planes are lightness and two colours, unless the file
                // says that they are red, green and blue.
                let named_so = adobe == Some(0) || (adobe.is_none() && ids == b"RGB");
                let rgb = ids.len() == 3 && !jfif && named_so;
                return (!rgb).then_some(header);
            }
            0xE0 if body.starts_with(b"AVI1\0") => return None,
            0xE0 => jfif |= body.len() >= 14 && body.starts_with(b"JFIF\0"),
            0xE1 if body.starts_with(b"http://ns.adobe.com/xmp/extension/") => return None,
            0xEE if body.starts_with(b"Adobe") => adobe = Some(*body.get(11)?),
            0xE1..=0xEF | 0xFE => {}
            _ => return None,
        }
    }
}

impl Header {
    pub(super) fn tables(&self, component: &Component) -> Option<Tables<'_>> {
        let ac = self.ac.get(component.ac)?.as_ref()?;
        let steps = self.steps.get(component.quantization)?.as_ref()?;
        Some(Tables {
            dc: self.dc.get(component.dc)?.as_ref()?.followed_by_end_of(ac),
            ac,
            places: std::array::from_fn(|index| {
                let step = steps.get(index).copied().unwrap_or(0);
                u32::from(step) << 8 | u32::from(POSITIONS[index])
            }),
        })
    }

    /// Size of the image and layout of its planes. Returns their names.
    fn read_frame(&mut self, body: &[u8]) -> Option<Vec<u8>> {
        let (&[8, h0, h1, w0, w1, count], components) = body.split_first_chunk()? else {
            return None;
        };
        self.height = usize::from(u16::from_be_bytes([h0, h1]));
        self.width = usize::from(u16::from_be_bytes([w0, w1]));
        let (components, []) = components.as_chunks::<3>() else {
            return None;
        };
        if self.width == 0
            || self.height == 0
            || !self.components.is_empty()
            || components.len() != usize::from(count)
        {
            return None;
        }
        for &[_, sampling, quantization] in components {
            self.components.push(Component {
                sampling: (usize::from(sampling >> 4), usize::from(sampling & 15)),
                quantization: usize::from(quantization),
                dc: 0,
                ac: 0,
            });
        }
        match &mut self.components[..] {
            // A lone plane is not subsampled, whatever the file says.
            [only] if (1..=4).contains(&only.sampling.0) && (1..=4).contains(&only.sampling.1) => {
                only.sampling = (1, 1);
            }
            [lightness, blue, red]
                if matches!(lightness.sampling, (1 | 2, 1 | 2))
                    && blue.sampling == (1, 1)
                    && red.sampling == (1, 1) => {}
            _ => return None,
        }
        let ids: Vec<u8> = components.iter().map(|c| c[0]).collect();
        let distinct = (1..ids.len()).all(|i| !ids[..i].contains(&ids[i]));
        distinct.then_some(ids)
    }

    fn read_steps(&mut self, mut body: &[u8]) -> Option<()> {
        while let Some((&kind, values)) = body.split_first() {
            let table = self.steps.get_mut(usize::from(kind & 15))?;
            let size = match kind >> 4 {
                0 => 1,
                1 => 2,
                _ => return None,
            };
            let (values, after) = values.split_at_checked(64 * size)?;
            let mut steps = [0; 64];
            for (step, value) in steps.iter_mut().zip(values.chunks_exact(size)) {
                *step = value
                    .iter()
                    .fold(0, |step, &byte| step << 8 | u16::from(byte));
            }
            *table = Some(steps);
            body = after;
        }
        Some(())
    }

    fn read_huffman(&mut self, mut body: &[u8]) -> Option<()> {
        while let Some((&kind, after)) = body.split_first() {
            let (counts, after) = after.split_first_chunk::<16>()?;
            let total = counts.iter().map(|&count| usize::from(count)).sum();
            let (symbols, after) = after.split_at_checked(total)?;
            let index = usize::from(kind & 15);
            match kind >> 4 {
                0 => *self.dc.get_mut(index)? = Some(Table::dc(counts, symbols)?),
                1 => *self.ac.get_mut(index)? = Some(Table::ac(counts, symbols)?),
                _ => return None,
            }
            body = after;
        }
        Some(())
    }

    /// The only scan must hold the whole image.
    fn read_scan(&mut self, body: &[u8], ids: &[u8]) -> Option<()> {
        let (&count, body) = body.split_first()?;
        let (components, &[0, 63, 0]) = body.split_last_chunk()? else {
            return None;
        };
        let (components, []) = components.as_chunks::<2>() else {
            return None;
        };
        if components.is_empty()
            || components.len() != usize::from(count)
            || !components.iter().map(|c| c[0]).eq(ids.iter().copied())
        {
            return None;
        }
        for (component, &[_, tables]) in self.components.iter_mut().zip(components) {
            component.dc = usize::from(tables >> 4);
            component.ac = usize::from(tables & 15);
        }
        Some(())
    }
}
