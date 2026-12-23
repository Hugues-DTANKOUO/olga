//! Splits a format code into its sections and tells what each one is.
//!
//! A code holds up to four sections separated by `;`, for positive, negative,
//! zero and text values, or for whatever their conditions (`[>=100]`) say.
//! Brackets are resolved here so that the formatters only see what is drawn:
//! `[$€-40C]` becomes the literal `"€"`, elapsed-time markers (`[h]`) stay, and
//! brackets without a textual effect (colours, bare locales) are dropped.
//!
//! The section semantics follow Apache POI's `CellFormatPart` and LibreOffice's
//! sign rule (see ATTRIBUTION.md).

use super::contract::{FormatWarning, FormatWarningKind};

/// Excel refuses longer codes, and nothing downstream has to size a buffer
/// from an unbounded run of placeholders.
const MAX_CODE_LENGTH: usize = 255;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct FormatSection {
    /// What the formatter of `kind` renders.
    pub(super) body: String,

    pub(super) condition: Option<Condition>,

    pub(super) kind: SectionKind,

    /// The body draws the minus of negative values itself, as `(0.00)` or
    /// `-0.00` in a negative section; prepending one would double it.
    pub(super) has_sign: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SectionKind {
    /// The `General` keyword, possibly among literals, or an empty body.
    General,
    /// `0`/`#`/`?` placeholders, or literals only.
    Number,
    /// Calendar tokens (`y`, `m`, `d`, `h`, `s`, `am/pm`).
    Date,
    /// A duration: `[h]`, `[m]` or `[s]`.
    Elapsed,
    /// `@`.
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Condition {
    LessThan(f64),
    LessOrEqual(f64),
    Equal(f64),
    NotEqual(f64),
    GreaterOrEqual(f64),
    GreaterThan(f64),
}

impl Condition {
    pub(super) fn matches(&self, value: f64) -> bool {
        match *self {
            Condition::LessThan(t) => value < t,
            Condition::LessOrEqual(t) => value <= t,
            Condition::Equal(t) => (value - t).abs() < f64::EPSILON,
            Condition::NotEqual(t) => (value - t).abs() >= f64::EPSILON,
            Condition::GreaterOrEqual(t) => value >= t,
            Condition::GreaterThan(t) => value > t,
        }
    }

    fn is_negative_only(&self) -> bool {
        match *self {
            Condition::LessThan(t) => t <= 0.0,
            Condition::LessOrEqual(t) | Condition::Equal(t) => t < 0.0,
            _ => false,
        }
    }

    fn takes_all_but_negatives(&self) -> bool {
        match *self {
            Condition::GreaterOrEqual(t) => t <= 0.0,
            Condition::GreaterThan(t) => t < 0.0,
            _ => false,
        }
    }
}

/// The sections of a format code, at least one.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ParsedFormat {
    pub(super) sections: Vec<FormatSection>,
}

/// Split a format code into sections.
///
/// Fails on an unterminated bracket and on a code Excel would refuse for its
/// length.
pub(super) fn split_format(code: &str) -> Result<ParsedFormat, FormatWarning> {
    if code.chars().count() > MAX_CODE_LENGTH {
        return Err(FormatWarning::new(
            FormatWarningKind::UnhandledNumberFormat,
            code.chars().take(64).collect::<String>(),
            String::new(),
            format!("format code is longer than {MAX_CODE_LENGTH} characters"),
        ));
    }

    let mut sections = Vec::with_capacity(4);
    let mut current = SectionBuilder::default();
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match c {
            ';' => sections.push(std::mem::take(&mut current).finish()),
            '"' => {
                // An unterminated quote runs to the end; the formatters treat
                // it as a literal.
                let rest = chars.as_str();
                let end = rest.find('"').map_or(rest.len(), |i| i + 1);
                let (literal, rest) = rest.split_at(end);
                current.push_inert('"', literal);
                chars = rest.chars();
            }
            '\\' | '_' | '*' => {
                let rest = chars.as_str();
                let length = rest.chars().next().map_or(0, char::len_utf8);
                let (argument, rest) = rest.split_at(length);
                current.escapes_sign |= c == '\\' && matches!(argument, "-" | "(" | ")");
                current.push_inert(c, argument);
                chars = rest.chars();
            }
            '[' => {
                let Some((content, rest)) = split_bracket(chars.as_str()) else {
                    return Err(FormatWarning::new(
                        FormatWarningKind::MalformedFormatCode,
                        code,
                        String::new(),
                        "unterminated bracket in format code",
                    ));
                };
                current.push_bracket(content);
                chars = rest.chars();
            }
            ' ' if current.body.is_empty() => {}
            _ => current.push_active(c),
        }
    }
    sections.push(current.finish());

    for idx in 0..sections.len() {
        sections[idx].has_sign &= is_negative_section(&sections, idx);
    }
    Ok(ParsedFormat { sections })
}

/// Split at the `]` that closes a bracket whose `[` was consumed; a quoted `]`
/// (`[$"€"-40C]`) does not count.
fn split_bracket(rest: &str) -> Option<(&str, &str)> {
    let mut in_quotes = false;
    let end = rest.find(|c| {
        in_quotes ^= c == '"';
        c == ']' && !in_quotes
    })?;
    Some((&rest[..end], &rest[end + 1..]))
}

#[derive(Default)]
struct SectionBuilder {
    body: String,
    /// The body in lowercase, with a NUL for everything that is not grammar:
    /// quoted text, brackets, and the character after `\`, `_` or `*`.
    grammar: String,
    condition: Option<Condition>,
    is_elapsed: bool,
    escapes_sign: bool,
}

impl SectionBuilder {
    fn push_active(&mut self, c: char) {
        self.body.push(c);
        self.grammar.push(c.to_ascii_lowercase());
    }

    fn push_inert(&mut self, marker: char, text: &str) {
        self.body.push(marker);
        self.body.push_str(text);
        self.grammar.push('\0');
    }

    fn push_bracket(&mut self, content: &str) {
        if let Some(currency) = content.strip_prefix('$') {
            // `[$symbol-locale]`; the symbol is optional.
            let symbol = currency.split('-').next().unwrap_or("").replace('"', "");
            if !symbol.is_empty() {
                self.push_inert('"', &format!("{symbol}\""));
            }
        } else if elapsed_marker(content).is_some() {
            self.push_inert('[', &format!("{content}]"));
            self.is_elapsed = true;
        } else if let Some(condition) = parse_condition(content) {
            self.condition = Some(condition);
        }
    }

    fn finish(self) -> FormatSection {
        FormatSection {
            kind: self.kind(),
            has_sign: self.escapes_sign || self.grammar.replace("e-", "").contains(['-', '(', ')']),
            body: self.body,
            condition: self.condition,
        }
    }

    fn kind(&self) -> SectionKind {
        let has = |tokens: &[char]| self.grammar.contains(tokens);
        if self.is_elapsed {
            SectionKind::Elapsed
        } else if has(&['@']) {
            SectionKind::Text
        } else if self.body.trim().is_empty() || self.grammar.contains("general") {
            SectionKind::General
        } else if has(&['y', 'd', 'h', 's'])
            || self.grammar.contains("am/pm")
            || self.grammar.contains("a/p")
            // On its own `m` is a month, but next to placeholders (`0m`) a unit.
            || has(&['m']) && !has(&['0', '#', '?'])
        {
            SectionKind::Date
        } else {
            SectionKind::Number
        }
    }
}

/// The unit and width of an elapsed-time bracket: `hh` is `('h', 2)`.
pub(super) fn elapsed_marker(content: &str) -> Option<(char, usize)> {
    let unit = content.chars().next()?.to_ascii_lowercase();
    let is_run = content.chars().all(|c| c.to_ascii_lowercase() == unit);
    (is_run && matches!(unit, 'h' | 'm' | 's')).then_some((unit, content.len()))
}

fn parse_condition(content: &str) -> Option<Condition> {
    type Constructor = fn(f64) -> Condition;
    const OPERATORS: [(&str, Constructor); 6] = [
        (">=", Condition::GreaterOrEqual),
        ("<=", Condition::LessOrEqual),
        ("<>", Condition::NotEqual),
        (">", Condition::GreaterThan),
        ("<", Condition::LessThan),
        ("=", Condition::Equal),
    ];
    let content = content.trim();
    let (threshold, constructor) = OPERATORS
        .iter()
        .find_map(|(operator, new)| Some((content.strip_prefix(operator)?, new)))?;
    threshold.trim().parse().ok().map(constructor)
}

/// Whether a section only ever receives negative values. Elsewhere a literal
/// `-` or `(` is text (`0.0\ \(\k\)`, `yyyy-mm-dd`) and says nothing of the
/// sign.
fn is_negative_section(sections: &[FormatSection], idx: usize) -> bool {
    let mut conditions = sections.iter().filter_map(|s| s.condition);
    match sections[idx].condition {
        Some(condition) => condition.is_negative_only(),
        None if sections.iter().all(|s| s.condition.is_none()) => idx == 1,
        None => conditions.any(|c| c.takes_all_but_negatives()),
    }
}

/// Index of the section that applies to a numeric value.
///
/// With conditions, the first that matches wins, then the last section without
/// one that is not for text. Otherwise sections are positive, negative and zero, in that order; a
/// missing zero section falls back to the positive one.
pub(super) fn select_section_index(parsed: &ParsedFormat, value: f64) -> usize {
    let sections = &parsed.sections;
    if sections.iter().any(|s| s.condition.is_some()) {
        return sections
            .iter()
            .position(|s| s.condition.is_some_and(|c| c.matches(value)))
            .or_else(|| {
                sections
                    .iter()
                    .rposition(|s| s.condition.is_none() && s.kind != SectionKind::Text)
            })
            .unwrap_or(sections.len() - 1);
    }
    match sections.len() {
        0 | 1 => 0,
        _ if value < 0.0 => 1,
        2 => 0,
        _ if value > 0.0 => 0,
        _ => 2,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(code: &str) -> ParsedFormat {
        split_format(code).expect("format code should parse")
    }

    // --- Section split ------------------------------------------------------

    #[test]
    fn single_section_is_preserved_verbatim() {
        let p = parse("0.00");
        assert_eq!(p.sections.len(), 1);
        assert_eq!(p.sections[0].body, "0.00");
    }

    #[test]
    fn two_sections_split_on_semicolon() {
        let p = parse("0.00;(0.00)");
        assert_eq!(p.sections.len(), 2);
        assert_eq!(p.sections[0].body, "0.00");
        assert_eq!(p.sections[1].body, "(0.00)");
    }

    #[test]
    fn four_sections_split_in_order() {
        let p = parse("#,##0.00;-#,##0.00;\"zero\";@");
        assert_eq!(p.sections.len(), 4);
        assert_eq!(p.sections[0].body, "#,##0.00");
        assert_eq!(p.sections[1].body, "-#,##0.00");
        assert_eq!(p.sections[2].body, "\"zero\"");
        assert_eq!(p.sections[3].body, "@");
    }

    #[test]
    fn semicolon_inside_quotes_does_not_split() {
        let p = parse(r#""a;b";0"#);
        assert_eq!(p.sections.len(), 2);
        assert_eq!(p.sections[0].body, r#""a;b""#);
        assert_eq!(p.sections[1].body, "0");
    }

    #[test]
    fn semicolon_inside_brackets_does_not_split() {
        let p = parse("[>=100]0.0;[<0]0.0");
        assert_eq!(p.sections.len(), 2);
        assert_eq!(p.sections[0].body, "0.0");
        assert_eq!(p.sections[1].body, "0.0");
    }

    #[test]
    fn backslash_escape_protects_semicolon() {
        let p = parse(r"0\;0;0.0");
        assert_eq!(p.sections.len(), 2);
        assert_eq!(p.sections[0].body, r"0\;0");
        assert_eq!(p.sections[1].body, "0.0");
    }

    #[test]
    fn unterminated_quote_falls_through_leniently() {
        // POI-aligned: the section splitter no longer rejects an
        // unterminated `"` (e.g. `# ?/8"` for the manifest.xlsx
        // inch-mark). The remainder reaches the per-kind formatter,
        // which handles the trailing quote as a literal.
        let parsed = split_format("0.00\"unclosed").expect("lenient split");
        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].body, "0.00\"unclosed");
    }

    #[test]
    fn unterminated_bracket_returns_malformed() {
        let err = split_format("[>=100 0.0").unwrap_err();
        assert_eq!(err.kind, FormatWarningKind::MalformedFormatCode);
    }

    // --- Brackets -----------------------------------------------------------

    #[test]
    fn brackets_are_resolved_wherever_they_stand() {
        let cases: &[(&str, &str)] = &[
            ("[$-409]#,##0.00", "#,##0.00"),
            ("[$$-409]#,##0.00", r##""$"#,##0.00"##),
            (r#"[$"€"-40C]0"#, r#""€"0"#),
            (r"0\ [$CHF-100C]", r#"0\ "CHF""#),
            (r"0\ [$€-x-euro2]", r#"0\ "€""#),
            ("0[$MAD]", r#"0"MAD""#),
            ("[Red]0", "0"),
            ("[Color10]0", "0"),
            ("[$€-2][Red][>1]0", r#""€"0"#),
            (r#""[Red]"0"#, r#""[Red]"0"#),
            ("[h]:mm", "[h]:mm"),
        ];
        for &(code, body) in cases {
            assert_eq!(parse(code).sections[0].body, body, "{code}");
        }
    }

    #[test]
    fn condition_is_extracted_among_other_brackets() {
        for code in [
            "[>=100]0",
            "[Red][>=100][$$-409]0",
            "[Red][$-409][DBNum1][>= 100]0",
        ] {
            assert_eq!(
                parse(code).sections[0].condition,
                Some(Condition::GreaterOrEqual(100.0)),
                "{code}"
            );
        }
    }

    #[test]
    fn overlong_code_is_refused_with_an_excerpt() {
        assert!(split_format(&"0".repeat(255)).is_ok());
        let err = split_format(&"0".repeat(70_000)).unwrap_err();
        assert_eq!(err.kind, FormatWarningKind::UnhandledNumberFormat);
        assert!(err.format_code.len() < 100);
    }

    // --- Kind detection -----------------------------------------------------

    #[test]
    fn number_body_classifies_as_number() {
        assert_eq!(parse("#,##0.00").sections[0].kind, SectionKind::Number);
        assert_eq!(parse("0.0%").sections[0].kind, SectionKind::Number);
        // Scientific is still a Number body — exponent is a Number-formatter feature.
        assert_eq!(parse("0.00E+00").sections[0].kind, SectionKind::Number);
    }

    #[test]
    fn date_body_classifies_as_date() {
        assert_eq!(parse("yyyy-mm-dd").sections[0].kind, SectionKind::Date);
        assert_eq!(parse("h:mm AM/PM").sections[0].kind, SectionKind::Date);
        assert_eq!(
            parse("dddd, mmmm d, yyyy").sections[0].kind,
            SectionKind::Date
        );
    }

    #[test]
    fn elapsed_body_classifies_as_elapsed() {
        assert_eq!(parse("[h]:mm").sections[0].kind, SectionKind::Elapsed);
        assert_eq!(parse("[mm]:ss").sections[0].kind, SectionKind::Elapsed);
        assert_eq!(parse("[ss].000").sections[0].kind, SectionKind::Elapsed);
    }

    #[test]
    fn text_body_classifies_as_text() {
        assert_eq!(parse("@").sections[0].kind, SectionKind::Text);
    }

    #[test]
    fn general_body_classifies_as_general() {
        assert_eq!(parse("General").sections[0].kind, SectionKind::General);
        assert_eq!(parse("general").sections[0].kind, SectionKind::General);
    }

    #[test]
    fn only_grammar_characters_decide_the_kind() {
        let cases: &[(&str, SectionKind)] = &[
            // The letters of a currency, of padding and of fill are not dates.
            (r"0\ [$USD]", SectionKind::Number),
            (r"0\ [$kr-41D]", SectionKind::Number),
            ("0_d", SectionKind::Number),
            ("0*s", SectionKind::Number),
            (r#"0"@"#, SectionKind::Number),
            ("0[DBNum1]", SectionKind::Number),
            (r#"General" kg""#, SectionKind::General),
            (r#""General"0"#, SectionKind::Number),
            ("[$-409]h:mm AM/PM", SectionKind::Date),
            ("[$-409]mmmm", SectionKind::Date),
            ("[HH]:mm", SectionKind::Elapsed),
        ];
        for &(code, kind) in cases {
            assert_eq!(parse(code).sections[0].kind, kind, "{code}");
        }
    }

    // --- has_sign — the hasSign() contract -----------------------------------

    #[test]
    fn a_sign_counts_only_where_the_body_is_drawn_for_negatives() {
        let cases: &[(&str, usize, bool)] = &[
            ("0.00;(0.00)", 1, true),
            ("(0.00);0.00", 0, false),
            (r"0\ \(\k\)", 0, false),
            ("yyyy-mm-dd", 0, false),
            // Width hints and exponents draw no sign.
            ("0;0_)", 1, false),
            ("0;0*-", 1, false),
            ("0;0E-0", 1, false),
            ("[<0](0);0", 0, true),
            ("[<100](0);0", 0, false),
            ("[>=0]0;(0)", 1, true),
            ("[>=100]0;(0)", 1, false),
        ];
        for &(code, idx, expected) in cases {
            assert_eq!(parse(code).sections[idx].has_sign, expected, "{code}");
        }
    }

    #[test]
    fn positive_body_has_no_sign() {
        assert!(!parse("#,##0.00").sections[0].has_sign);
        assert!(!parse("0.0%").sections[0].has_sign);
    }

    #[test]
    fn negative_with_literal_minus_has_sign() {
        let p = parse("0.00;-0.00");
        assert!(!p.sections[0].has_sign);
        assert!(
            p.sections[1].has_sign,
            "section 2 literal `-` must set has_sign"
        );
    }

    #[test]
    fn accounting_parens_has_sign() {
        let p = parse("#,##0.00;(#,##0.00)");
        assert!(!p.sections[0].has_sign);
        assert!(p.sections[1].has_sign, "section 2 parens must set has_sign");
    }

    #[test]
    fn quoted_dash_does_not_count_as_sign() {
        // `"--"` inside quotes is a literal run, not a sign marker.
        let p = parse(r#""--"0.00;"--"0.00"#);
        assert!(!p.sections[0].has_sign);
        assert!(!p.sections[1].has_sign);
    }

    #[test]
    fn escaped_dash_counts_as_sign() {
        // `\-` is the canonical declaration of a literal minus; POI
        // treats it as a sign marker so the engine doesn't double up.
        let p = parse(r"0.00;\-0.00");
        assert!(p.sections[1].has_sign);
    }

    #[test]
    fn watchlist_custom_bps_section_has_sign() {
        // The exact format that produces `-+1bps` on calamine. POI's
        // has_sign on the negative section is what the new pipeline
        // uses to stop prepending its own minus.
        let p = parse(r#"+0"bps";-0"bps""#);
        assert_eq!(p.sections.len(), 2);
        assert!(!p.sections[0].has_sign); // `+` does NOT count — only `-`, `(`, `)`
        assert!(
            p.sections[1].has_sign,
            "negative section literal `-` must set has_sign"
        );
    }

    // --- selectFormat dispatch ---------------------------------------------

    #[test]
    fn one_section_selects_always_zero() {
        let p = parse("0.00");
        assert_eq!(select_section_index(&p, 42.0), 0);
        assert_eq!(select_section_index(&p, -42.0), 0);
        assert_eq!(select_section_index(&p, 0.0), 0);
    }

    #[test]
    fn two_sections_split_pos_zero_vs_neg() {
        let p = parse("0.00;-0.00");
        assert_eq!(select_section_index(&p, 42.0), 0);
        assert_eq!(select_section_index(&p, 0.0), 0);
        assert_eq!(select_section_index(&p, -42.0), 1);
    }

    #[test]
    fn three_sections_split_pos_neg_zero() {
        let p = parse("0.00;-0.00;\"zero\"");
        assert_eq!(select_section_index(&p, 42.0), 0);
        assert_eq!(select_section_index(&p, -42.0), 1);
        assert_eq!(select_section_index(&p, 0.0), 2);
    }

    #[test]
    fn four_sections_split_pos_neg_zero_text() {
        let p = parse("0.00;-0.00;\"zero\";@");
        assert_eq!(select_section_index(&p, 42.0), 0);
        assert_eq!(select_section_index(&p, -42.0), 1);
        assert_eq!(select_section_index(&p, 0.0), 2);
        // Text section index is 3; numeric caller never lands on it.
    }

    #[test]
    fn conditional_sections_select_by_match() {
        let p = parse("[>=100]0.0;[<0]0.0;0.0");
        assert_eq!(select_section_index(&p, 150.0), 0);
        assert_eq!(select_section_index(&p, -5.0), 1);
        assert_eq!(select_section_index(&p, 50.0), 2);
        // The text section never takes a number.
        let p = parse("[>=100]0.0;0;@");
        assert_eq!(select_section_index(&p, 50.0), 1);
    }
}
