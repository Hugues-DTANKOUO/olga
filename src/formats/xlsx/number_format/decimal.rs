//! The decimal digits a cell value is displayed from.
//!
//! Excel works on 15 significant decimal digits, not on the binary value:
//! `1.005` is stored just below itself and still rounds to `1.01`. Rounding,
//! percent and scaling are therefore done on the digits.

/// A non-negative number, `0.d1d2d3… × 10^point`, without trailing zeros.
/// Zero has no digits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decimal {
    digits: Vec<u8>,
    point: i32,
}

impl Decimal {
    /// Digits of `|value|`; a non-finite value reads as zero.
    ///
    /// Whole numbers keep every digit they were stored with: a 16-digit
    /// identifier must not lose its last one to the 15-digit rule, which only
    /// exists to hide the noise of binary fractions.
    pub(super) fn new(value: f64) -> Self {
        let value = value.abs();
        let text = if value.fract() == 0.0 {
            format!("{value:e}")
        } else {
            format!("{value:.14e}")
        };
        let (mantissa, exponent) = text.split_once('e').unwrap_or(("0", "0"));
        let mut decimal = Self {
            digits: mantissa
                .bytes()
                .filter(u8::is_ascii_digit)
                .map(|b| b - b'0')
                .collect(),
            point: exponent.parse::<i32>().unwrap_or(0) + 1,
        };
        decimal.trim();
        decimal
    }

    pub(super) fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// Power of ten of the first significant digit.
    pub(super) fn exponent(&self) -> i32 {
        self.point - 1
    }

    pub(super) fn shift(&mut self, power: i32) {
        if !self.is_zero() {
            self.point += power;
        }
    }

    /// Round half up to `places` digits after the decimal point.
    pub(super) fn round(&mut self, places: usize) {
        let keep = i64::from(self.point) + places as i64;
        let Ok(keep) = usize::try_from(keep) else {
            self.digits.clear();
            self.trim();
            return;
        };
        let Some(&next) = self.digits.get(keep) else {
            return;
        };
        self.digits.truncate(keep);
        if next >= 5 {
            while self.digits.last() == Some(&9) {
                self.digits.pop();
            }
            match self.digits.last_mut() {
                Some(last) => *last += 1,
                None => {
                    self.digits.push(1);
                    self.point += 1;
                }
            }
        }
        self.trim();
    }

    /// Digits before the decimal point, empty below 1.
    pub(super) fn integer_digits(&self) -> String {
        (0..self.point).map(|i| self.digit_at(i)).collect()
    }

    /// The first `places` digits after the decimal point.
    pub(super) fn fraction_digits(&self, places: usize) -> String {
        (self.point..)
            .take(places)
            .map(|i| self.digit_at(i))
            .collect()
    }

    /// Every digit, positional: `1234.5`, `0.001`, `0`.
    pub(super) fn to_plain_string(&self) -> String {
        let mut out = self.integer_digits();
        if out.is_empty() {
            out.push('0');
        }
        let places = self.digits.len() as i64 - i64::from(self.point);
        if let Ok(places @ 1..) = usize::try_from(places) {
            out.push('.');
            out.push_str(&self.fraction_digits(places));
        }
        out
    }

    fn digit_at(&self, index: i32) -> char {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.digits.get(i))
            .map_or('0', |&d| char::from(b'0' + d))
    }

    fn trim(&mut self) {
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.point = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_the_displayed_digits_half_up() {
        let cases: &[(f64, usize, &str)] = &[
            (1.005, 2, "1.01"),
            (8.165, 2, "8.17"),
            (0.5, 0, "1"),
            (0.05, 1, "0.1"),
            (0.05, 0, "0"),
            (0.004, 1, "0"),
            (99.95, 1, "100"),
            (0.1 + 0.2, 20, "0.3"),
            (1234.5, 0, "1235"),
        ];
        for &(value, places, expected) in cases {
            let mut decimal = Decimal::new(value);
            decimal.round(places);
            assert_eq!(decimal.to_plain_string(), expected, "{value} to {places}");
        }
    }

    #[test]
    fn whole_numbers_keep_all_their_digits() {
        for value in [1_234_567_890_123_456.0, 9_007_199_254_740_991.0, 0.0] {
            assert_eq!(Decimal::new(value).to_plain_string(), format!("{value}"));
        }
    }
}
