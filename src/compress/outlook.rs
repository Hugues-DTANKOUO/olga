//! Guesses which steps a document will need from the first images.

use std::ops::RangeInclusive;

/// What the images seen so far tell of the size of the document.
#[derive(Clone)]
pub(super) struct Outlook {
    /// Bytes of all but the images.
    rest: f64,
    /// Weight of all the images.
    weight: f64,
    /// For each step, bytes and weight of the images whose form is known.
    seen: Vec<(f64, f64)>,
    /// Number of images seen.
    images: u32,
}

impl Outlook {
    /// Before any image was seen: `rest` is the size of all but the images,
    /// and `weight` what these weigh together.
    pub(super) fn new(rest: usize, weight: f64, steps: usize) -> Self {
        Self {
            rest: rest as f64,
            weight,
            seen: vec![(0.0, 0.0); steps],
            images: 0,
        }
    }

    /// Take an image into account, with its size at the steps where it is
    /// known.
    pub(super) fn add(&mut self, weight: f64, sizes: impl Fn(usize) -> Option<usize>) {
        self.images += 1;
        for (step, (bytes, seen)) in self.seen.iter_mut().enumerate() {
            if let Some(size) = sizes(step) {
                *bytes += size as f64;
                *seen += weight;
            }
        }
    }

    /// Expected size of the document at a step.
    fn size(&self, step: usize) -> f64 {
        /// What a page of text usually takes at the last step, for its weight.
        const USUAL: f64 = 0.012;
        /// Usual ratio between the sizes of two steps.
        const RATIO: f64 = 1.4;
        let last = self.seen.len() - 1;
        // A small picture alone tells nothing of the pages.
        let enough = self
            .seen
            .iter()
            .fold(0.0, |most: f64, seen| most.max(seen.1))
            / 2.0;
        let known = (0..=last).filter(|&step| enough > 0.0 && self.seen[step].1 >= enough);
        let (closest, bytes) = known
            .min_by_key(|known| known.abs_diff(step))
            .map_or((last, USUAL), |known| {
                (known, self.seen[known].0 / self.seen[known].1)
            });
        self.rest + self.weight * bytes * RATIO.powi(closest as i32 - step as i32)
    }

    /// The steps the document needs to take `target` bytes: the first that
    /// fits, and the one before.
    ///
    /// When a step takes about `target` bytes, only that one is sure to be
    /// needed: reading an image again later costs less than a useless form.
    pub(super) fn steps(&self, target: usize) -> RangeInclusive<usize> {
        // The more images were seen, the better the others are known.
        let doubt = 0.1 / f64::from(self.images + 1).sqrt();
        let last = self.seen.len() - 1;
        for step in 0..=last {
            let ratio = self.size(step) / target as f64;
            if ratio < 1.0 - doubt {
                return step.saturating_sub(1)..=step;
            }
            if ratio < 1.0 + doubt {
                return step..=step;
            }
        }
        last..=last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An outlook after images of a total weight of `seen` out of 10, whose
    /// forms take these sizes.
    fn outlook(sizes: [f64; 4], seen: f64) -> Outlook {
        Outlook {
            rest: 1000.0,
            weight: 10.0,
            seen: sizes.map(|size| (size * seen / 10.0, seen)).to_vec(),
            images: 1,
        }
    }

    #[test]
    fn two_steps_are_enough_when_the_sizes_are_known() {
        let outlook = outlook([8000.0, 5000.0, 4000.0, 3000.0], 2.0);
        assert_eq!(outlook.steps(20_000), 0..=0);
        assert_eq!(outlook.steps(8000), 0..=1);
        assert_eq!(outlook.steps(5500), 1..=2);
        assert_eq!(outlook.steps(4500), 2..=3);
        assert_eq!(outlook.steps(2000), 3..=3);
    }

    #[test]
    fn a_step_close_to_the_target_is_tried_alone() {
        let mut outlook = outlook([8000.0, 5000.0, 4000.0, 3000.0], 2.0);
        for target in [5700, 6300] {
            assert_eq!(outlook.steps(target), 1..=1);
        }
        outlook.images = 30;
        assert_eq!(outlook.steps(5700), 1..=2);
        assert_eq!(outlook.steps(6300), 0..=1);
    }

    #[test]
    fn one_step_tells_about_the_others() {
        let mut outlook = outlook([0.0; 4], 0.0);
        outlook.seen[2] = (3000.0, 10.0);
        assert_eq!(outlook.steps(100_000), 0..=0);
        assert_eq!(outlook.steps(6000), 0..=1);
        assert_eq!(outlook.steps(4500), 1..=2);
        assert_eq!(outlook.steps(3500), 2..=3);
    }

    #[test]
    fn a_small_picture_does_not_tell_about_pages() {
        let mut outlook = outlook([0.0; 4], 0.0);
        outlook.seen[0] = (4000.0, 5.0);
        assert_eq!(outlook.steps(6500), 1..=1);
        outlook.seen[1] = (900.0, 0.1);
        assert_eq!(outlook.steps(6500), 1..=1);
    }
}
