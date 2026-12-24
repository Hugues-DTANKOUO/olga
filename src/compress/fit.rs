//! Chooses the detail each image keeps.
//!
//! Without a size to reach, every image gets the first step. With one, the
//! document needs two steps: the finest at which it fits, and the one before,
//! that the images which ask for the least room keep. Which ones they are is
//! guessed from a few images spread over the document, then from more and
//! more of them, so that each image is decoded once and given these two forms
//! while its pixels are at hand. The guess only saves time: the steps are
//! chosen from the sizes measured in the end, and a form that is missing then
//! is made.

use std::ops::RangeInclusive;

use lopdf::{Document, Object, ObjectId};

use super::images::{Candidate, ImageSettings, Opened};
use super::outlook::Outlook;
use super::replacement::Replacement;
use super::save::size_with;
use super::streams::{compressed_again, in_parallel};
use crate::error::IdpResult;

/// An image and the forms found for it.
#[derive(Clone)]
struct Image {
    id: ObjectId,
    candidate: Candidate,
    /// The form of each step, once it was looked for: `None` inside when
    /// there is none worth having.
    forms: Vec<Option<Option<Replacement>>>,
    /// How much it is expected to weigh beside the others.
    weight: f64,
    /// Bytes of the original.
    original: usize,
    /// The original was coded as tightly as possible.
    is_tight: bool,
}

impl Image {
    /// The smallest form of the steps up to `step`, the finest of them when
    /// several are as small. `None` stands for the original.
    fn best(&self, step: usize) -> Option<&Replacement> {
        let forms = self.forms[..=step].iter().flatten().flatten();
        let smaller = forms.filter(|form| form.size() < self.original);
        smaller.min_by_key(|form| form.size())
    }

    fn size(&self, step: usize) -> usize {
        self.best(step).map_or(self.original, Replacement::size)
    }

    /// `None` when the form of this step was not looked for.
    fn known_size(&self, step: usize) -> Option<usize> {
        self.forms[step].as_ref().map(|_| self.size(step))
    }

    /// The next step to look for, among the `wanted` ones.
    fn missing(&self, wanted: RangeInclusive<usize>) -> Option<usize> {
        let finest = *wanted.start();
        if let Some(step) = wanted.rev().find(|&step| self.forms[step].is_none()) {
            return Some(step);
        }
        // A page may be ink on paper at one step and not at the next. The
        // layers of a finer step can then be the smaller form.
        let is_layered = matches!(self.forms[finest], Some(Some(Replacement::Layered(_))));
        let finer = finest.checked_sub(1)?;
        (self.candidate.is_page() && !is_layered && self.forms[finer].is_none()).then_some(finer)
    }
}

/// Find the replacements that let the document take at most `target` bytes, if
/// there is a target, with as much detail as possible. When none does, find
/// the smallest ones.
pub(super) fn fit(
    document: &mut Document,
    candidates: Vec<(ObjectId, Candidate)>,
    steps: &[ImageSettings],
    target: Option<usize>,
    threads: usize,
) -> IdpResult<Vec<(ObjectId, Replacement)>> {
    if candidates.is_empty() || steps.is_empty() {
        return Ok(Vec::new());
    }
    let mut fitting = Fitting {
        images: images(document, candidates, steps),
        document,
        steps,
        threads,
    };
    let chosen = match target {
        Some(target) => fitting.steps_for(target)?,
        None => {
            fitting.look_for(&fitting.all(), |_| 0..=0);
            vec![0; fitting.images.len()]
        }
    };
    if !fitting.is_smaller(&chosen)? {
        return Ok(Vec::new());
    }
    Ok(replacements(&fitting.images, &chosen)
        .map(|(id, replacement)| (id, replacement.clone()))
        .collect())
}

fn images(
    document: &Document,
    candidates: Vec<(ObjectId, Candidate)>,
    steps: &[ImageSettings],
) -> Vec<Image> {
    let images = candidates.into_iter().filter_map(|(id, candidate)| {
        let original = document.objects.get(&id)?.as_stream().ok()?.content.len();
        Some(Image {
            id,
            forms: vec![None; steps.len()],
            // Of two scans of the same size, the heavier takes more room once
            // layered, but not in proportion.
            weight: (original as f64 * candidate.pixels() as f64).sqrt(),
            candidate,
            original,
            is_tight: false,
        })
    });
    images.collect()
}

/// What takes the place of each image at the step `chosen` for it.
fn replacements<'a>(
    images: &'a [Image],
    chosen: &'a [usize],
) -> impl Iterator<Item = (ObjectId, &'a Replacement)> {
    let images = images.iter().zip(chosen);
    images.filter_map(|(image, &step)| Some((image.id, image.best(step)?)))
}

struct Fitting<'a> {
    document: &'a mut Document,
    steps: &'a [ImageSettings],
    threads: usize,
    images: Vec<Image>,
}

impl Fitting<'_> {
    fn all(&self) -> Vec<usize> {
        (0..self.images.len()).collect()
    }

    /// Look for the `wanted` forms of some images that were not looked for yet.
    fn look_for(
        &mut self,
        images: &[usize],
        wanted: impl Fn(&Image) -> RangeInclusive<usize> + Sync,
    ) {
        let missing: Vec<usize> = images
            .iter()
            .copied()
            .filter(|&i| {
                let image = &self.images[i];
                image.missing(wanted(image)).is_some()
            })
            .collect();
        let (document, steps) = (&*self.document, self.steps);
        let found = in_parallel(&missing, self.threads, |&i| {
            let mut image = self.images[i].clone();
            let original = look_for_forms(document, &mut image, steps, &wanted);
            (image, original)
        });
        for (i, (image, original)) in missing.into_iter().zip(found) {
            if let Some(original) = original {
                self.document.objects.insert(image.id, original);
            }
            self.images[i] = image;
        }
    }

    /// Size of the document with each image at the step `chosen` for it.
    fn size(&mut self, chosen: &[usize]) -> IdpResult<usize> {
        size_with(self.document, replacements(&self.images, chosen))
    }

    /// Whether the document shrinks with each image at the step `chosen` for it.
    fn is_smaller(&mut self, chosen: &[usize]) -> IdpResult<bool> {
        /// More than it takes to describe a replacement.
        const DESCRIPTION: usize = 4096;
        let images = self.images.iter().zip(chosen);
        let saved: usize = images
            .map(|(image, &step)| image.original.saturating_sub(image.size(step)))
            .sum();
        Ok(saved > DESCRIPTION * chosen.len()
            || self.size(chosen)? < size_with(self.document, std::iter::empty())?)
    }

    /// The step of each image for the document to take at most `target` bytes.
    fn steps_for(&mut self, target: usize) -> IdpResult<Vec<usize>> {
        let mut step = self.guess(target)?;
        // The finest step that may fit, and the finest that does.
        let (mut low, mut high) = (0, self.steps.len());
        let mut room = 0;
        let mut excess = 0;
        while low < high {
            step = step.clamp(low, high - 1);
            self.look_for(&self.all(), |_| step..=step);
            let size = self.size(&vec![step; self.images.len()])?;
            if size <= target {
                (high, room) = (step, target - size);
                step = step.saturating_sub(1);
            } else {
                excess = size - target;
                low = step + 1;
                step = low;
            }
        }
        let last = self.steps.len() - 1;
        if high > last && excess < target / 10 {
            // Now and then, an image takes less room at a finer step.
            self.look_for(&self.all(), |_| 0..=last);
        }
        if high == 0 || high > last {
            return Ok(vec![high.min(last); self.images.len()]);
        }
        self.use_room(high, room, target)
    }

    /// Give images the detail of the step before `step` back, as long as
    /// `room` allows. Those that ask for the least go first, so that as many
    /// as possible do.
    fn use_room(&mut self, step: usize, room: usize, target: usize) -> IdpResult<Vec<usize>> {
        let mut costs: Vec<(usize, usize)> = self
            .images
            .iter()
            .map(|image| image.size(step - 1) - image.size(step))
            .zip(0..)
            .filter(|(cost, _)| *cost > 0)
            .collect();
        costs.sort_unstable();
        let mut room = room;
        loop {
            let mut chosen = vec![step; self.images.len()];
            let mut used = 0;
            for (cost, i) in &costs {
                if used + cost > room {
                    break;
                }
                used += cost;
                chosen[*i] = step - 1;
            }
            let size = self.size(&chosen)?;
            if size <= target || used == 0 {
                return Ok(chosen);
            }
            // The sizes of the forms leave out part of what describes them.
            room = used.saturating_sub(size - target);
        }
    }

    /// Look for forms of all the images, and tell the step at which the
    /// document should fit.
    fn guess(&mut self, target: usize) -> IdpResult<usize> {
        let originals: usize = self.images.iter().map(|image| image.original).sum();
        let all = size_with(self.document, std::iter::empty())?;
        let rest = all.saturating_sub(originals);
        let weight = self.images.iter().map(|image| image.weight).sum::<f64>();
        let mut outlook = Outlook::new(rest, weight, self.steps.len());
        // Small pictures tell little of the pages, and come last. Multiples of
        // the golden ratio come sorted from places spread over the document.
        let light = weight / self.images.len() as f64 / 2.0;
        let mut order = self.all();
        order.sort_by_key(|&i| {
            let spread = (i as u32 + 1).wrapping_mul(0x9E37_79B9);
            (self.images[i].weight < light, spread)
        });
        let mut rest = &order[..];
        while !rest.is_empty() {
            let seen = order.len() - rest.len();
            let (batch, after) = rest.split_at((seen + 1).min(rest.len()));
            self.look_for(batch, |image| {
                let mut outlook = outlook.clone();
                outlook.add(image.weight, |step| image.known_size(step));
                outlook.steps(target)
            });
            for &i in batch {
                let image = &self.images[i];
                outlook.add(image.weight, |step| image.known_size(step));
            }
            rest = after;
        }
        Ok(*outlook.steps(target).end())
    }
}

/// Look for the `wanted` forms of an image, decoding it at most once. Return
/// the original if it was coded more tightly.
fn look_for_forms(
    document: &Document,
    image: &mut Image,
    steps: &[ImageSettings],
    wanted: impl Fn(&Image) -> RangeInclusive<usize>,
) -> Option<Object> {
    let stream = document.objects.get(&image.id)?.as_stream().ok()?;
    let candidate = image.candidate.clone();
    let mut opened: Option<Option<Opened>> = None;
    while let Some(step) = image.missing(wanted(image)) {
        let settings = &steps[step];
        let form = candidate.may_shrink(stream, settings).then(|| {
            opened
                .get_or_insert_with(|| candidate.open(stream, image.is_tight))
                .as_mut()?
                .form(settings)
        });
        image.forms[step] = Some(form.flatten());
    }
    if image.is_tight {
        return None;
    }
    // The original is only coded again when it has to be weighed, or stays.
    let stays = image.forms.iter().any(|form| matches!(form, Some(None)));
    let tighter = opened.flatten().and_then(Opened::into_tighter);
    let tighter = match tighter {
        None if stays => compressed_again(stream),
        None => return None,
        Some(tighter) => tighter,
    };
    image.is_tight = true;
    let tighter = tighter?;
    image.original = tighter.content.len();
    Some(Object::Stream(tighter))
}

#[cfg(test)]
mod tests {
    use lopdf::{Stream, dictionary};

    use super::*;
    use crate::compress::CompressionLevel;
    use crate::compress::placement::Placement;

    /// Photographs, each with more grain than the one before.
    fn photographs(document: &mut Document) -> Vec<(ObjectId, Candidate)> {
        let mut random = 7u32;
        let mut photograph = |grain: u32| {
            let samples = (0..200 * 200).map(|i| {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (60 + i / 400 + (random >> 16) % grain) as u8
            });
            let dict = dictionary! {
                "Subtype" => "Image", "Width" => 200, "Height" => 200,
                "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray",
            };
            let stream = Stream::new(dict, samples.collect());
            let placement = Placement {
                width: 0.7,
                height: 0.7,
                opaque: true,
            };
            let candidate = Candidate::new(document, &stream, placement, false).unwrap();
            (document.add_object(stream), candidate)
        };
        (0..9).map(|i| photograph(4 + 11 * i)).collect()
    }

    #[test]
    fn guessing_only_saves_time() {
        let steps = CompressionLevel::Balanced.steps();
        let mut document = Document::with_version("1.5");
        let candidates = photographs(&mut document);
        let with = |step: usize| {
            let mut document = document.clone();
            let chosen = fit(&mut document, candidates.clone(), &steps[step..], None, 1).unwrap();
            size_with(&mut document, chosen.iter().map(|(id, form)| (*id, form))).unwrap()
        };
        let (largest, smallest) = (with(0), with(steps.len() - 1));
        assert!(smallest * 3 < largest * 2);

        for part in 0..=12 {
            let target = smallest + (largest - smallest) * part / 12;
            let mut choices = Vec::new();
            for (threads, all_known) in [(1, false), (3, false), (1, true)] {
                let mut document = document.clone();
                let images = images(&document, candidates.clone(), steps);
                let mut fitting = Fitting {
                    document: &mut document,
                    steps,
                    threads,
                    images,
                };
                if all_known {
                    fitting.look_for(&fitting.all(), |_| 0..=steps.len() - 1);
                }
                let chosen = fitting.steps_for(target).unwrap();
                assert!(fitting.size(&chosen).unwrap() <= target);
                let sizes = fitting.images.iter().zip(&chosen);
                choices.push(sizes.map(|(i, &step)| i.size(step)).collect::<Vec<_>>());
            }
            assert_eq!(choices[0], choices[1]);
            assert_eq!(choices[0], choices[2]);
        }
    }
}
