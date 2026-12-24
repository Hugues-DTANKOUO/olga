//! Finds how to lay an image out in the least room.

use super::huffman::{Codes, Histogram};
use super::scans::{Component, bits_after};

/// What a scan holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// The averages of the blocks.
    Averages,
    /// The frequencies from one place to another.
    Band(u8, u8),
    /// Everything.
    Blocks,
}

/// A part of a component, and the tables that code it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Scan {
    pub(super) component: usize,
    pub(super) part: Part,
    pub(super) average_table: usize,
    pub(super) band_table: usize,
}

/// The scans of an image, and their codes.
pub(super) struct Layout {
    pub(super) scans: Vec<Scan>,
    pub(super) averages: Vec<Codes>,
    pub(super) bands: Vec<Codes>,
}

/// Bits of the header of a scan.
const HEADER: usize = 80;

/// In a photograph, the lightness has so many frequencies that slow and fast
/// ones, up to `SPLIT` and above, deserve codes of their own. It is not worth
/// the look with less than `BUSY` of them.
const SPLIT: u8 = 14;
const BUSY: usize = 40_000;

impl Layout {
    /// The layout that takes the least room.
    ///
    /// Splitting the frequencies of an image into several scans, which makes
    /// it progressive, lets empty blocks be counted together: it is what suits
    /// paper. An image of a few blocks is better off with fewer scans.
    pub(super) fn smallest(components: &[Component]) -> Self {
        let averages: Vec<Histogram> = components
            .iter()
            .map(|component| {
                let mut histogram = [0; 256];
                component.put_averages(&mut histogram);
                histogram
            })
            .collect();
        let band = |component: &Component, first, last| {
            let mut histogram = [0; 256];
            component.put_band(first, last, &mut histogram);
            histogram
        };
        let bands: Vec<Histogram> = components.iter().map(|c| band(c, 1, 63)).collect();
        let blocks: Vec<Histogram> = components
            .iter()
            .zip(&bands)
            .map(|(component, band)| component.block_histogram(band))
            .collect();

        // Baseline readers have room for two tables of each kind.
        let one_pass = (Tables::smallest(&averages, 2), Tables::smallest(&blocks, 2));
        let one_pass_size = one_pass.0.size + one_pass.1.size + HEADER * components.len();

        let mut histograms = bands;
        let mut parts: Vec<(usize, Part)> = (0..components.len())
            .map(|component| (component, Part::Band(1, 63)))
            .collect();
        if components[0].coefficients.len() > BUSY {
            let halves = [
                band(&components[0], 1, SPLIT),
                band(&components[0], SPLIT + 1, 63),
            ];
            let size = |histogram| size(&Codes::new(histogram), histogram);
            if size(&halves[0]) + size(&halves[1]) + HEADER < size(&histograms[0]) {
                histograms.splice(..1, halves);
                let halves = [Part::Band(1, SPLIT), Part::Band(SPLIT + 1, 63)];
                parts.splice(..1, halves.map(|half| (0, half)));
            }
        }
        let averages = Tables::smallest(&averages, 4);
        let bands = Tables::smallest(&histograms, 4);
        let progressive_size =
            averages.size + bands.size + HEADER * (components.len() + parts.len());

        if one_pass_size <= progressive_size {
            let (averages, bands) = one_pass;
            return Self {
                scans: (0..components.len())
                    .map(|component| Scan {
                        component,
                        part: Part::Blocks,
                        average_table: averages.used[component],
                        band_table: bands.used[component],
                    })
                    .collect(),
                averages: averages.codes,
                bands: bands.codes,
            };
        }
        let first = (0..components.len()).map(|component| Scan {
            component,
            part: Part::Averages,
            average_table: averages.used[component],
            band_table: 0,
        });
        let then = parts
            .iter()
            .zip(&bands.used)
            .map(|(&(component, part), &table)| Scan {
                component,
                part,
                average_table: 0,
                band_table: table,
            });
        Self {
            scans: first.chain(then).collect(),
            averages: averages.codes,
            bands: bands.codes,
        }
    }

    pub(super) fn is_progressive(&self) -> bool {
        self.scans.iter().any(|scan| scan.part != Part::Blocks)
    }
}

/// The codes of several scans.
struct Tables {
    codes: Vec<Codes>,
    /// The codes that each scan uses.
    used: Vec<usize>,
    /// Bits of the tables and of the scans.
    size: usize,
}

impl Tables {
    /// Codes for each histogram, or shared when a table weighs more than it
    /// saves. The two last histograms are those of the colours, if any.
    fn smallest(histograms: &[Histogram], most: usize) -> Self {
        let count = histograms.len();
        let mut best: Option<Self> = None;
        let apart: Vec<usize> = (0..count).collect();
        let colors = (0..count).map(|i| i.min(count.saturating_sub(2))).collect();
        for used in [apart, colors, vec![0; count]] {
            let tables = used.iter().max().map_or(0, |&last| last + 1);
            if tables > most {
                continue;
            }
            let mut merged = vec![[0; 256]; tables];
            for (histogram, &table) in histograms.iter().zip(&used) {
                for (sum, uses) in merged[table].iter_mut().zip(histogram) {
                    *sum = uses.saturating_add(*sum);
                }
            }
            let codes: Vec<Codes> = merged.iter().map(Codes::new).collect();
            let size = codes.iter().zip(&merged).map(|(c, h)| size(c, h)).sum();
            if best.as_ref().is_none_or(|best| size < best.size) {
                best = Some(Self { codes, used, size });
            }
        }
        best.expect("one table always does")
    }
}

/// Bits of the table and of all the symbols of a histogram.
fn size(codes: &Codes, histogram: &Histogram) -> usize {
    let symbols = codes.lengths().map(|(symbol, length)| {
        histogram[usize::from(symbol)] as usize * (length as usize + bits_after(symbol))
    });
    symbols.sum::<usize>() + 8 * codes.table_size()
}
