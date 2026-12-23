//! Renders a Number or General section body against a cell value.
//!
//! The body is tokenised, the value is turned into decimal digits (after `%`
//! and scaling commas), and the digits are dealt out to the placeholders where
//! they stand, so `000-00-0000` or `(###) ###-####` keep their separators.
//!
//! * `0` always shows a digit, `#` only a significant one, `?` pads with a
//!   space. Digits that exceed the integer placeholders go to the first one.
//! * `,` between integer placeholders groups thousands; after the last
//!   placeholder of a segment it divides by 1000, once per comma.
//! * `E+` / `E-` is scientific notation. With several integer placeholders the
//!   exponent moves in steps of that count (`##0.0E+0` is engineering notation).
//! * `?/?` and `?/8` are fractions, in reduced form.
//! * `_x` renders as one space and `*x` as nothing: column widths are unknown
//!   at extraction time.
//! * An unterminated `"` is a literal, as in the inch mark of `# ?/8"`.

use super::contract::{FormatWarning, FormatWarningKind};
use super::decimal::Decimal;
use super::general_formatter::format_general_exact;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Digit(DigitPlace),
    Decimal,
    Group,
    Percent,
    Exponent(ExpSign),
    /// The `General` keyword, possibly among literals: `General" kg"`.
    General,
    Literal(String),
    Pad,
    Slash,
    /// The `8` of `?/8`.
    FixedDenom(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DigitPlace {
    /// `0`
    Required,
    /// `#`
    Optional,
    /// `?`
    Space,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpSign {
    /// `E+`
    Always,
    /// `E-`
    MinusOnly,
}

/// Render a Number- or General-kind section body against a non-negative value.
///
/// Fails when the body ends in a backslash or holds a `/` without a numerator
/// placeholder and a valid denominator.
pub(super) fn format_number_body(
    abs_value: f64,
    prepend_minus: bool,
    body: &str,
) -> Result<String, FormatWarning> {
    let tokens = tokenize(body)?;
    // The minus goes against the number, not before the padding: `_(0.00_)`
    // shows ` -5.00 `.
    let pads = tokens.iter().take_while(|t| **t == Token::Pad).count();
    let tokens = &tokens[pads..];
    let mut out = " ".repeat(pads);
    if prepend_minus {
        out.push('-');
    }
    if tokens.contains(&Token::General) {
        for token in tokens {
            match token {
                Token::General => out.push_str(&format_general_exact(abs_value)),
                other => emit_literal(&mut out, other),
            }
        }
    } else if tokens.contains(&Token::Slash) {
        let Some(layout) = detect_fraction(tokens) else {
            return Err(FormatWarning::new(
                FormatWarningKind::FormatFeatureFraction,
                body,
                format!("{abs_value}"),
                "fraction body lacks a numerator placeholder or a valid denominator",
            ));
        };
        render_fraction(&mut out, abs_value, tokens, &layout);
    } else {
        render_number(&mut out, abs_value, tokens);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

fn tokenize(body: &str) -> Result<Vec<Token>, FormatWarning> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut chars = body.chars();

    while let Some(c) = chars.next() {
        match c {
            '0' => tokens.push(Token::Digit(DigitPlace::Required)),
            '#' => tokens.push(Token::Digit(DigitPlace::Optional)),
            '?' => tokens.push(Token::Digit(DigitPlace::Space)),
            '.' => tokens.push(Token::Decimal),
            ',' => tokens.push(Token::Group),
            '%' => tokens.push(Token::Percent),
            'E' | 'e' if chars.as_str().starts_with('+') => {
                chars.next();
                tokens.push(Token::Exponent(ExpSign::Always));
            }
            'E' | 'e' if chars.as_str().starts_with('-') => {
                chars.next();
                tokens.push(Token::Exponent(ExpSign::MinusOnly));
            }
            'G' | 'g'
                if chars
                    .as_str()
                    .get(..6)
                    .is_some_and(|rest| rest.eq_ignore_ascii_case("eneral")) =>
            {
                chars.nth(5);
                tokens.push(Token::General);
            }
            '"' => match chars.as_str().split_once('"') {
                Some((literal, rest)) => {
                    push_literal(&mut tokens, literal);
                    chars = rest.chars();
                }
                None => push_literal(&mut tokens, "\""),
            },
            '\\' => {
                let Some(next) = chars.next() else {
                    return Err(FormatWarning::new(
                        FormatWarningKind::MalformedFormatCode,
                        body,
                        String::new(),
                        "trailing backslash in number body",
                    ));
                };
                push_literal(&mut tokens, next.encode_utf8(&mut [0; 4]));
            }
            '_' => {
                chars.next();
                tokens.push(Token::Pad);
            }
            '*' => {
                chars.next();
            }
            '/' => {
                tokens.push(Token::Slash);
                let rest = chars.as_str();
                let end = rest
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len());
                let (denominator, rest) = rest.split_at(end);
                if let Ok(n @ 1..) = denominator.parse::<u32>() {
                    tokens.push(Token::FixedDenom(n));
                }
                chars = rest.chars();
            }
            other => push_literal(&mut tokens, other.encode_utf8(&mut [0; 4])),
        }
    }
    Ok(tokens)
}

fn push_literal(tokens: &mut Vec<Token>, text: &str) {
    if let Some(Token::Literal(last)) = tokens.last_mut() {
        last.push_str(text);
    } else {
        tokens.push(Token::Literal(text.to_string()));
    }
}

// ---------------------------------------------------------------------------
// Decimal and scientific rendering
// ---------------------------------------------------------------------------

fn render_number(out: &mut String, abs_value: f64, tokens: &[Token]) {
    let (mantissa, exponent) = split_before(tokens, |t| matches!(t, Token::Exponent(_)));
    let (integer, fraction) = split_before(mantissa, |t| *t == Token::Decimal);
    let integer_places = places(integer).count();
    let fraction_places = places(fraction).count();

    let percents = tokens.iter().filter(|t| **t == Token::Percent).count() as i32;
    let scaling = (trailing_commas(integer) + trailing_commas(fraction)) as i32;
    let mut number = Decimal::new(abs_value);
    number.shift(2 * percents - 3 * scaling);

    let mut power = 0;
    if !exponent.is_empty() && !number.is_zero() {
        let step = integer_places.max(1) as i32;
        power = number.exponent().div_euclid(step) * step;
        number.shift(-power);
        number.round(fraction_places);
        if number.exponent() >= step {
            number.shift(-step);
            power += step;
        }
    } else {
        number.round(fraction_places);
    }

    let mut digits = number.integer_digits();
    if digits.is_empty()
        && integer_places > 1
        && places(integer).all(|place| place == DigitPlace::Optional)
    {
        digits.push('0');
    }
    emit_integer(out, integer, &digits, is_grouped(integer));
    if integer_places == 0 && fraction_places > 0 {
        out.push_str(&digits);
    }
    emit_fraction(out, fraction, &number.fraction_digits(fraction_places));

    if let Some((Token::Exponent(sign), rest)) = exponent.split_first() {
        out.push('E');
        if power < 0 {
            out.push('-');
        } else if *sign == ExpSign::Always {
            out.push('+');
        }
        let digits = power.unsigned_abs().to_string();
        if places(rest).next().is_none() {
            out.push_str(&digits);
        }
        emit_integer(out, rest, &digits, false);
    }
}

fn split_before(tokens: &[Token], is_marker: impl Fn(&Token) -> bool) -> (&[Token], &[Token]) {
    tokens.split_at(tokens.iter().position(is_marker).unwrap_or(tokens.len()))
}

fn places(tokens: &[Token]) -> impl Iterator<Item = DigitPlace> + '_ {
    tokens.iter().filter_map(|t| match t {
        Token::Digit(place) => Some(*place),
        _ => None,
    })
}

fn last_place(tokens: &[Token]) -> Option<usize> {
    tokens.iter().rposition(|t| matches!(t, Token::Digit(_)))
}

fn trailing_commas(tokens: &[Token]) -> usize {
    last_place(tokens).map_or(0, |last| {
        tokens[last..]
            .iter()
            .filter(|t| **t == Token::Group)
            .count()
    })
}

fn is_grouped(tokens: &[Token]) -> bool {
    last_place(tokens).is_some_and(|last| tokens[..last].contains(&Token::Group))
}

/// Emit a token that stands for itself whatever the value is.
fn emit_literal(out: &mut String, token: &Token) {
    match token {
        Token::Literal(text) => out.push_str(text),
        Token::Pad => out.push(' '),
        Token::Percent => out.push('%'),
        _ => {}
    }
}

/// Deal `digits` out to the placeholders, last digit to last placeholder.
fn emit_integer(out: &mut String, tokens: &[Token], digits: &str, grouped: bool) {
    let count = places(tokens).count();
    let mut remaining = count;
    let mut started = false;
    for token in tokens {
        let Token::Digit(place) = token else {
            emit_literal(out, token);
            continue;
        };
        // The first placeholder also takes every digit the format has no
        // room for.
        let from = if remaining == count {
            digits.len().max(count)
        } else {
            remaining
        };
        remaining -= 1;
        for power in (remaining..from).rev() {
            let digit = digits
                .len()
                .checked_sub(power + 1)
                .and_then(|i| digits.as_bytes().get(i))
                .map(|&byte| char::from(byte));
            let digit = match (digit, place) {
                (Some(digit), _) => digit,
                (None, DigitPlace::Required) => '0',
                (None, _) if started => '0',
                (None, DigitPlace::Space) => ' ',
                (None, DigitPlace::Optional) => continue,
            };
            started |= digit != ' ';
            out.push(digit);
            if grouped && started && power > 0 && power % 3 == 0 {
                out.push(',');
            }
        }
    }
}

/// Emit the decimal point and the fraction; `digits` has one per placeholder.
fn emit_fraction(out: &mut String, tokens: &[Token], digits: &str) {
    let shown = places(tokens)
        .zip(digits.chars())
        .enumerate()
        .filter(|(_, (place, digit))| *place == DigitPlace::Required || *digit != '0')
        .last()
        .map_or(0, |(i, _)| i + 1);
    let shows_point = shown > 0
        || places(tokens).any(|place| place == DigitPlace::Space)
        || tokens
            .iter()
            .any(|t| matches!(t, Token::Literal(_) | Token::Pad));

    let mut digits = digits.chars().enumerate();
    for token in tokens {
        match token {
            Token::Decimal if shows_point => out.push('.'),
            Token::Digit(place) => match digits.next() {
                Some((i, digit)) if i < shown => out.push(digit),
                _ if *place == DigitPlace::Space => out.push(' '),
                _ => {}
            },
            other => emit_literal(out, other),
        }
    }
}

// ---------------------------------------------------------------------------
// Fractions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DenomSpec {
    /// `?/8`: the fraction is rounded to eighths, then reduced.
    Fixed(u32),
    /// `?/??`: the closest fraction whose denominator fits that many digits.
    Auto(usize),
}

/// Token ranges of a fraction body: integer part, numerator, denominator,
/// suffix.
#[derive(Debug, Clone, Copy)]
struct FractionLayout {
    numerator_start: usize,
    suffix_start: usize,
    denominator: DenomSpec,
}

fn detect_fraction(tokens: &[Token]) -> Option<FractionLayout> {
    let slash = tokens.iter().position(|t| *t == Token::Slash)?;
    let is_place = |t: &&Token| matches!(t, Token::Digit(_));

    let numerator_places = tokens[..slash].iter().rev().take_while(is_place).count();
    if numerator_places == 0 {
        return None;
    }
    let (denominator, length) = match tokens.get(slash + 1)? {
        Token::FixedDenom(n) => (DenomSpec::Fixed(*n), 1),
        Token::Digit(_) => {
            let count = tokens[slash + 1..].iter().take_while(is_place).count();
            (DenomSpec::Auto(count), count)
        }
        _ => return None,
    };
    Some(FractionLayout {
        numerator_start: slash - numerator_places,
        suffix_start: slash + 1 + length,
        denominator,
    })
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

/// Numerator and denominator for `frac` in `[0, 1)`, reduced. `(0, _)` drops
/// the fraction and `(1, 1)` rounds up to the next whole number.
fn approximate(frac: f64, spec: DenomSpec) -> (u64, u64) {
    match spec {
        DenomSpec::Fixed(d) => {
            let n = (frac * f64::from(d)).round() as u64;
            let d = u64::from(d);
            let common = gcd(n, d);
            (n / common, d / common)
        }
        // A double tells fractions apart up to about seven digits.
        DenomSpec::Auto(places) => closest_fraction(frac, 10u64.pow(places.min(7) as u32) - 1),
    }
}

/// Closest fraction to `frac` with a denominator of at most `max`, by
/// continued fractions: the answer is the last convergent that fits or the
/// last semiconvergent.
fn closest_fraction(frac: f64, max: u64) -> (u64, u64) {
    const SCALE: u64 = 1 << 53;
    let (mut n, mut d) = ((frac * SCALE as f64) as u64, SCALE);
    let (mut p0, mut q0, mut p1, mut q1) = (0u64, 1u64, 1u64, 0u64);
    while d != 0 {
        let a = n / d;
        // The first term is 0 because `frac` < 1, so `q1` is 1 from then on.
        if q1 > 0 && a > (max - q0) / q1 {
            let k = (max - q0) / q1;
            let semi = (p0 + k * p1, q0 + k * q1);
            let error = |(p, q): (u64, u64)| (frac - p as f64 / q as f64).abs();
            return if error(semi) < error((p1, q1)) {
                semi
            } else {
                (p1, q1)
            };
        }
        (p0, q0, p1, q1) = (p1, q1, p0 + a * p1, q0 + a * q1);
        (n, d) = (d, n % d);
    }
    (p1, q1)
}

fn render_fraction(out: &mut String, abs_value: f64, tokens: &[Token], layout: &FractionLayout) {
    let (mut numerator, denominator) = approximate(abs_value.fract(), layout.denominator);
    let mut whole = abs_value.trunc();
    if numerator >= denominator {
        whole += 1.0;
        numerator = 0;
    }

    let integer = &tokens[..layout.numerator_start];
    let shows_fraction = numerator != 0;
    let shows_whole = whole != 0.0
        || !shows_fraction
        || places(integer).any(|place| place == DigitPlace::Required);
    let digits = Decimal::new(whole).to_plain_string();

    let (prefix, integer) = split_before(integer, |t| matches!(t, Token::Digit(_)));
    for token in prefix {
        emit_literal(out, token);
    }
    match last_place(integer) {
        _ if !shows_whole => {}
        // Without a fraction, the separator before it goes too.
        Some(last) if !shows_fraction => {
            emit_integer(out, &integer[..=last], &digits, is_grouped(integer));
        }
        Some(_) => emit_integer(out, integer, &digits, is_grouped(integer)),
        // `?/?` leaves no room for the whole part; dropping it would change
        // the value.
        None => {
            out.push_str(&digits);
            if shows_fraction {
                out.push(' ');
            }
        }
    }
    if shows_fraction {
        out.push_str(&format!("{numerator}/{denominator}"));
    }
    for token in &tokens[layout.suffix_start..] {
        emit_literal(out, token);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(body: &str, value: f64) -> String {
        format_number_body(value.abs(), value < 0.0, body).expect("body should render")
    }

    fn fmt_abs(body: &str, abs_value: f64, prepend_minus: bool) -> String {
        format_number_body(abs_value, prepend_minus, body).expect("body should render")
    }

    // --- Plain integers ----------------------------------------------------

    #[test]
    fn plain_integer_no_padding() {
        assert_eq!(fmt("0", 42.0), "42");
        assert_eq!(fmt("0", 0.0), "0");
    }

    #[test]
    fn plain_integer_zero_pad() {
        assert_eq!(fmt("000", 42.0), "042");
        assert_eq!(fmt("00000", 3.0), "00003");
    }

    #[test]
    fn plain_integer_optional_no_pad() {
        assert_eq!(fmt("#####", 42.0), "42");
    }

    #[test]
    fn plain_integer_negative_prepends_minus() {
        assert_eq!(fmt("0", -42.0), "-42");
        assert_eq!(fmt("000", -5.0), "-005");
    }

    // --- Decimals -----------------------------------------------------------

    #[test]
    fn two_decimals_required() {
        assert_eq!(fmt("0.00", 1.5), "1.50");
        assert_eq!(fmt("0.00", 1.0), "1.00");
        assert_eq!(fmt("0.00", 0.0), "0.00");
    }

    #[test]
    fn rounds_half_away_from_zero() {
        // 2.918 rounded to 2 decimals → 2.92 (the watchlist canary).
        assert_eq!(fmt("0.00", 2.918), "2.92");
        // Round-up carries into the integer part cleanly.
        assert_eq!(fmt("0.0", 0.95), "1.0");
    }

    #[test]
    fn optional_trailing_zero_suppressed() {
        assert_eq!(fmt("0.0#", 1.0), "1.0");
        assert_eq!(fmt("0.0#", 1.2), "1.2");
        assert_eq!(fmt("0.0#", 1.23), "1.23");
    }

    #[test]
    fn decimal_dropped_when_all_fractional_optional_and_zero() {
        // `0.##` renders an integer as `"1"`, not `"1."`.
        assert_eq!(fmt("0.##", 1.0), "1");
        assert_eq!(fmt("0.##", 1.5), "1.5");
    }

    #[test]
    fn percent_multiplies_by_hundred() {
        assert_eq!(fmt("0%", 0.42), "42%");
        assert_eq!(fmt("0.0%", 0.42), "42.0%");
        // The original calamine-era regression: -2.6% on a -0.0261111
        // ratio. Passes abs + prepend_minus via `fmt`.
        assert_eq!(fmt("0.0%", -0.0261111), "-2.6%");
    }

    // --- Grouping and scaling ----------------------------------------------

    #[test]
    fn grouping_comma_inserts_thousands_separator() {
        assert_eq!(fmt("#,##0", 1234.0), "1,234");
        assert_eq!(fmt("#,##0", 1_234_567.0), "1,234,567");
        assert_eq!(fmt("#,##0", 42.0), "42");
    }

    #[test]
    fn grouping_plus_decimals() {
        assert_eq!(fmt("#,##0.00", 1234.5), "1,234.50");
        assert_eq!(fmt("#,##0.00", 0.0), "0.00");
    }

    #[test]
    fn trailing_comma_scales_by_thousand() {
        // `#,##0,` divides by 1000 before rendering.
        assert_eq!(fmt("#,##0,", 1_000_000.0), "1,000");
        assert_eq!(fmt("#,##0,,", 1_000_000_000.0), "1,000");
    }

    // --- Scientific --------------------------------------------------------

    #[test]
    fn watchlist_scientific_format_renders_correctly() {
        // The exact defect: `0.00E+00` on 2.918e13 used to render
        // `29180000000000.00`. POI-aligned: `2.92E+13`.
        assert_eq!(fmt("0.00E+00", 2.918e13), "2.92E+13");
    }

    #[test]
    fn scientific_small_value_renders_negative_exponent() {
        assert_eq!(fmt("0.00E+00", 5.2e-5), "5.20E-05");
    }

    #[test]
    fn scientific_minus_only_sign_suppresses_positive_plus() {
        assert_eq!(fmt("0.00E-00", 2.918e13), "2.92E13");
        assert_eq!(fmt("0.00E-00", 5.2e-5), "5.20E-05");
    }

    #[test]
    fn scientific_rounds_carries_exponent() {
        // 9.999e3 with `0.00E+00` rounds mantissa to 10.00 → carry to
        // 1.00E+04.
        assert_eq!(fmt("0.00E+00", 9.999e3), "1.00E+04");
    }

    #[test]
    fn scientific_zero_stable() {
        assert_eq!(fmt("0.00E+00", 0.0), "0.00E+00");
    }

    // --- Literals ----------------------------------------------------------

    #[test]
    fn currency_literal_prefix() {
        assert_eq!(fmt("$#,##0", 450_000.0), "$450,000");
    }

    #[test]
    fn watchlist_bps_positive_section() {
        // `+0"bps"` (the positive section body of the watchlist format).
        // has_sign is `false` for this section (the `+` doesn't count),
        // so the engine-level caller passes prepend_minus=false for
        // positive input, and the body's literal `+` renders verbatim.
        assert_eq!(fmt_abs("+0\"bps\"", 1.0, false), "+1bps");
    }

    #[test]
    fn watchlist_bps_negative_section_renders_single_minus() {
        // `-0"bps"` negative body: the section layer detects has_sign=true,
        // so the caller passes abs(value) and prepend_minus=false. The
        // body's literal `-` produces the sign. This is the fix for the
        // `-+1bps` double-sign defect.
        assert_eq!(fmt_abs("-0\"bps\"", 1.0, false), "-1bps");
    }

    #[test]
    fn literal_x_suffix() {
        assert_eq!(fmt("0.0\"x\"", 62.4), "62.4x");
        assert_eq!(fmt("0.0\"x\"", -62.4), "-62.4x");
    }

    #[test]
    fn backslash_escape_emits_literal() {
        assert_eq!(fmt(r"0\X", 5.0), "5X");
    }

    #[test]
    fn underscore_pad_emits_single_space() {
        assert_eq!(fmt("0_)", 5.0), "5 ");
    }

    #[test]
    fn star_fill_is_dropped() {
        assert_eq!(fmt("0*-", 5.0), "5");
    }

    // --- Fractions ---------------------------------------------------------

    #[test]
    fn fraction_fixed_denom_renders_mixed_form() {
        // The manifest defect: `96.125` with `# ?/8"` (bare trailing
        // inch-mark) must render as `96 1/8"`, not fall back to raw
        // decimal. The lenient tokenizer treats the unclosed `"` as a
        // literal suffix, which is what Excel does in practice.
        // `96.250` reduces to `96 1/4"` per the OpenXML reduction
        // convention (Excel + LibreOffice both reduce via GCD).
        assert_eq!(fmt(r#"# ?/8""#, 96.125), r#"96 1/8""#);
        assert_eq!(fmt(r#"# ?/8""#, 96.250), r#"96 1/4""#);
        assert_eq!(fmt(r#"# ?/8""#, 96.375), r#"96 3/8""#);
    }

    #[test]
    fn fraction_fixed_denom_whole_only_suppresses_fraction() {
        // `96.000` with `?/8` rounds the fractional part to 0/8. Excel
        // emits only the whole number; the numerator slot collapses.
        assert_eq!(fmt(r#"# ?/8""#, 96.0), r#"96""#);
    }

    #[test]
    fn fraction_fixed_denom_rounding_carries_to_whole() {
        // `96.9375` with `?/8` rounds to 8/8 → carry to 97 with no
        // fractional part.
        assert_eq!(fmt(r#"# ?/8""#, 96.9375), r#"97""#);
    }

    #[test]
    fn fraction_fixed_denom_is_reduced_to_canonical_form() {
        // Excel and LibreOffice both reduce fixed-denominator fractions
        // via GCD (OpenXML convention): `0.25` with `?/8` renders
        // `1/4`, not `2/8`. With a leading `#` the zero whole is
        // suppressed. `0.5` with `?/8` reduces `4/8` → `1/2`.
        assert_eq!(fmt("# ?/8", 0.25), "1/4");
        assert_eq!(fmt("# ?/8", 0.5), "1/2");
        // Non-reducible numerators stay literal — `0.125` → `1/8`.
        assert_eq!(fmt("# ?/8", 0.125), "1/8");
    }

    #[test]
    fn fraction_auto_denom_picks_best_rational() {
        // `# ?/?` bounds the denom at 9. `0.5` → `1/2`, `0.333…` → `1/3`.
        // Leading `#` suppresses the zero whole.
        assert_eq!(fmt("# ?/?", 0.5), "1/2");
        assert_eq!(fmt("# ?/?", 1.0 / 3.0), "1/3");
        assert_eq!(fmt("# ?/?", 2.5), "2 1/2");
    }

    #[test]
    fn fraction_auto_two_digit_denom_improves_precision() {
        // `??/??` unlocks denominators up to 99. For π's fractional part
        // (0.14159…), 14/99 ≈ 0.1414 is closer than any other rational
        // with denom ≤ 99, so brute-force picks `3 14/99`.
        let s = fmt("# ??/??", std::f64::consts::PI);
        assert_eq!(s, "3 14/99");
    }

    #[test]
    fn fraction_negative_value_prepends_minus() {
        assert_eq!(fmt(r#"# ?/8""#, -96.125), r#"-96 1/8""#);
    }

    #[test]
    fn fraction_zero_value_with_required_whole() {
        // `0 ?/?` forces the `0` whole to render even when there is no
        // fractional part.
        assert_eq!(fmt("0 ?/?", 0.0), "0");
    }

    #[test]
    fn fraction_improper_no_whole_placeholder_keeps_integer_inline() {
        // `?/?` with no integer placeholder still renders the whole part
        // inline (Excel behaviour) — dropping it would silently mangle
        // values ≥ 1.
        assert_eq!(fmt("?/?", 2.5), "2 1/2");
    }

    // --- Digits and placeholders -------------------------------------------

    #[test]
    fn digits_go_to_the_placeholder_they_belong_to() {
        let cases: &[(&str, f64, &str)] = &[
            ("000-00-0000", 123_456_789.0, "123-45-6789"),
            ("000-00-0000", 1234.0, "000-00-1234"),
            ("(###) ###-####", 8_005_551_234.0, "(800) 555-1234"),
            (r"0#\ ##\ ##\ ##\ ##", 612_345_678.0, "06 12 34 56 78"),
            (r"#\ ##0.00", 1_234_567.5, "1234 567.50"),
            (r"0.00\ 00", 1.2345, "1.23 45"),
            ("#,##0", 1_234_567.0, "1,234,567"),
            ("0,000", 5.0, "0,005"),
            ("0##", 5.0, "005"),
            (".00", 12.5, "12.50"),
            // `?` keeps the column, but only for digits that do not count.
            ("0.??", 1.05, "1.05"),
            ("0.??", 1.5, "1.5 "),
            ("???", 5.0, "  5"),
            (r#""-"??"#, 0.0, "-  "),
        ];
        for &(body, value, expected) in cases {
            assert_eq!(fmt(body, value), expected, "{body} on {value}");
        }
    }

    #[test]
    fn rounding_works_on_the_decimal_value() {
        let cases: &[(&str, f64, &str)] = &[
            ("0.00", 1.005, "1.01"),
            ("0.00", 8.165, "8.17"),
            ("#,##0.00", 1234.565, "1,234.57"),
            ("0%", 0.285, "29%"),
            ("0%", 0.145, "15%"),
            ("0.0E+0", 1.25, "1.3E+0"),
            // A 16-digit number formatted as a plain integer keeps them all.
            ("0", 1_234_567_890_123_456.0, "1234567890123456"),
        ];
        for &(body, value, expected) in cases {
            assert_eq!(fmt(body, value), expected, "{body} on {value}");
        }
    }

    #[test]
    fn scaling_commas_count_on_both_sides_of_the_point() {
        let cases: &[(&str, f64, &str)] = &[
            (r#"0.0,,"M""#, 1_500_000.0, "1.5M"),
            (r#"#,##0.00,"k""#, 2500.0, "2.50k"),
            (r"$0.0,,\M", 2_300_000.0, "$2.3M"),
            (r#"0,"k""#, 2500.0, "3k"),
        ];
        for &(body, value, expected) in cases {
            assert_eq!(fmt(body, value), expected, "{body} on {value}");
        }
    }

    #[test]
    fn several_integer_placeholders_step_the_exponent() {
        let cases: &[(f64, &str)] = &[
            (12345.0, "12.3E+3"),
            (1234.5, "1.2E+3"),
            (123_456.0, "123.5E+3"),
            (999.96, "1.0E+3"),
            (0.00012, "120.0E-6"),
            (0.0, "0.0E+0"),
        ];
        for &(value, expected) in cases {
            assert_eq!(fmt("##0.0E+0", value), expected, "{value}");
        }
    }

    #[test]
    fn extreme_values_and_widths_stay_exact() {
        assert_eq!(fmt("0.00", 1e308), format!("1{}.00", "0".repeat(308)));
        assert_eq!(fmt("# ?/?", 1e300), format!("1{}", "0".repeat(300)));
        let zeros = "0".repeat(200);
        assert_eq!(fmt(&format!("0.{zeros}"), 2.0), format!("2.{zeros}"));
        assert_eq!(fmt(&format!("0E+{zeros}"), 1.0), format!("1E+{zeros}"));
    }

    #[test]
    fn wide_denominators_are_found_without_trying_them_all() {
        let cases: &[(&str, f64, &str)] = &[
            ("# ??????????????????/??????????????????", 0.75, "3/4"),
            ("# ???/???", std::f64::consts::PI, "3 16/113"),
            ("# ?/?", 0.95, "1"),
            ("# ?/?", 5.01, "5"),
            ("$# ?/?", 0.5, "$1/2"),
        ];
        for &(body, value, expected) in cases {
            assert_eq!(fmt(body, value), expected, "{body} on {value}");
        }
    }

    #[test]
    fn closest_fraction_agrees_with_an_exhaustive_search() {
        for step in 1..400u32 {
            let frac = f64::from(step) / 400.0 + 1e-4;
            let error = |(n, d): (u64, u64)| (frac - n as f64 / d as f64).abs();
            let best = (1..=99u64)
                .map(|d| error(((frac * d as f64).round() as u64, d)))
                .fold(f64::INFINITY, f64::min);
            let found = closest_fraction(frac, 99);
            assert!(
                found.1 <= 99 && (error(found) - best).abs() < 1e-12,
                "{frac}"
            );
        }
    }

    // --- Out-of-scope grammar raises warnings ------------------------------

    #[test]
    fn fraction_without_numerator_placeholder_returns_warning() {
        // `/8` has no numerator placeholder → malformed per the grammar.
        let err = format_number_body(0.5, false, "/8").unwrap_err();
        assert_eq!(err.kind, FormatWarningKind::FormatFeatureFraction);
    }

    #[test]
    fn unterminated_quoted_literal_renders_leniently_as_literal() {
        // POI's regex-based tokenizer skips unmatched `"`. We mirror
        // that: `0"bps` renders the `"bps` as a literal suffix rather
        // than failing the whole cell, so a forgotten closing quote
        // doesn't silently drop a column's formatting.
        assert_eq!(fmt("0\"bps", 1.0), "1\"bps");
        // Bare trailing `"` — the manifest.xlsx inch-mark case — lands
        // as a single literal char.
        assert_eq!(fmt("0\"", 5.0), "5\"");
    }

    #[test]
    fn trailing_backslash_returns_malformed() {
        let err = format_number_body(1.0, false, "0\\").unwrap_err();
        assert_eq!(err.kind, FormatWarningKind::MalformedFormatCode);
    }

    // --- Sign interaction with the section layer --------------------------

    #[test]
    fn prepend_minus_applied_when_body_has_no_sign() {
        // Single section `0.00`, negative value: section layer sets
        // has_sign=false and prepend_minus=true.
        assert_eq!(fmt_abs("0.00", 1.0, true), "-1.00");
    }

    #[test]
    fn prepend_minus_not_applied_when_body_has_its_own_sign() {
        // Mimics the POI dispatch for `0.00;(0.00)` negative body with
        // value -5: has_sign=true (parens), prepend_minus=false, body
        // renders `(5.00)`.
        assert_eq!(fmt_abs("(0.00)", 5.0, false), "(5.00)");
    }
}
