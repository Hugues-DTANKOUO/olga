//! Covers the parts of a page that differ from its scan with rectangles.

/// A grid of page zones that do not look like the scan.
pub(super) struct Zones {
    /// Side of a zone, in pixels of the page.
    pub(super) size: usize,
    pub(super) columns: usize,
    pub(super) rows: usize,
    pub(super) differ: Vec<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rectangle {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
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
pub(super) fn rectangles(zones: &Zones) -> Vec<Rectangle> {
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
