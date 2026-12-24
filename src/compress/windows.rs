//! Sums and maxima of consecutive values.

/// Combines consecutive values, such as adding them, keeping its buffers from
/// one row to the next.
#[derive(Default)]
pub(super) struct Windows<T> {
    combined: Vec<T>,
    /// The values combined by 1, 2, 4, 8...
    powers: Vec<T>,
    next: Vec<T>,
}

impl<T: Copy> Windows<T> {
    /// Combine every `count` consecutive values. Going through those combined
    /// by 2, 4, 8... rather than a running sum lets it vectorize.
    pub(super) fn of(&mut self, values: &[T], count: usize, combine: impl Fn(T, T) -> T) -> &[T] {
        self.powers.clear();
        self.powers.extend_from_slice(values);
        self.combined.clear();
        let mut done = 0;
        let mut size = 1;
        while done < count {
            if count & size != 0 {
                let powers = &self.powers[done.min(self.powers.len())..];
                if done == 0 {
                    self.combined.extend_from_slice(powers);
                } else {
                    self.combined.truncate(powers.len());
                    for (combined, &power) in self.combined.iter_mut().zip(powers) {
                        *combined = combine(*combined, power);
                    }
                }
                done += size;
                if done == count {
                    break;
                }
            }
            self.next.clear();
            let pairs = self.powers.iter().zip(self.powers.iter().skip(size));
            self.next.extend(pairs.map(|(&a, &b)| combine(a, b)));
            std::mem::swap(&mut self.powers, &mut self.next);
            size *= 2;
        }
        &self.combined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_of_every_size() {
        let values: Vec<u16> = (0..40).map(|i| i * 7 % 31).collect();
        let mut windows = Windows::default();
        for count in 1..=values.len() + 1 {
            let sums: Vec<u16> = values.windows(count).map(|w| w.iter().sum()).collect();
            assert_eq!(windows.of(&values, count, |a, b| a + b), sums);
        }
    }
}
