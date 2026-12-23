//! Reading order of right-to-left text.
//!
//! Glyphs sorted from left to right spell Hebrew and Arabic backwards, but the
//! numbers and Latin words between them forwards.

use std::ops::Range;

use pdf_oxide::text::rtl_detector::is_rtl_text;

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Rtl,
    Ltr,
    Digit,
    Space,
    Neutral,
}

fn class(ch: char) -> Class {
    if is_rtl_text(ch as u32) {
        Class::Rtl
    } else if ch.is_numeric() {
        Class::Digit
    } else if ch.is_alphabetic() {
        Class::Ltr
    } else if ch.is_whitespace() {
        Class::Space
    } else {
        Class::Neutral
    }
}

/// Positions of `chars`, a line in visual order, in reading order. `None` when
/// that is the order they are already in.
pub(crate) fn reading_order(chars: &[char]) -> Option<Vec<usize>> {
    if chars.iter().all(|&ch| !is_rtl_text(ch as u32)) {
        return None;
    }
    let classes: Vec<Class> = chars.iter().map(|&ch| class(ch)).collect();
    let count = |wanted| classes.iter().filter(|&&class| class == wanted).count();
    let mut order = Vec::with_capacity(chars.len());
    if count(Class::Rtl) >= count(Class::Ltr) {
        push_reversed(&classes, 0..chars.len(), &mut order);
        return Some(order);
    }
    // A left-to-right line: only the foreign phrases inside it turn around.
    let mut at = 0;
    while at < chars.len() {
        if classes[at] != Class::Rtl {
            order.push(at);
            at += 1;
            continue;
        }
        let end = classes[at..]
            .iter()
            .position(|&class| class == Class::Ltr)
            .map_or(chars.len(), |offset| at + offset);
        let end = classes[at..end]
            .iter()
            .rposition(|&class| class == Class::Rtl)
            .map_or(at + 1, |offset| at + offset + 1);
        push_reversed(&classes, at..end, &mut order);
        at = end;
    }
    Some(order)
}

/// Read a phrase from its right end, keeping the runs that read forwards.
fn push_reversed(classes: &[Class], range: Range<usize>, order: &mut Vec<usize>) {
    let mut end = range.end;
    while end > range.start {
        let start = forward_run_start(classes, range.start, end);
        order.extend(start..end);
        end = start;
    }
}

/// Start of the run ending just before `end` that reads from left to right: a
/// number, or Latin words with whatever separates them. A single character
/// when there is none.
fn forward_run_start(classes: &[Class], floor: usize, end: usize) -> usize {
    let last = end - 1;
    if !matches!(classes[last], Class::Ltr | Class::Digit) {
        return last;
    }
    let floor = classes[floor..end]
        .iter()
        .rposition(|&class| class == Class::Rtl)
        .map_or(floor, |offset| floor + offset + 1);
    let run = &classes[floor..end];
    // Two numbers side by side are read from the right like everything else.
    let floor = if run.contains(&Class::Ltr) {
        floor
    } else {
        run.iter()
            .rposition(|&class| class == Class::Space)
            .map_or(floor, |offset| floor + offset + 1)
    };
    classes[floor..end]
        .iter()
        .position(|class| matches!(class, Class::Ltr | Class::Digit))
        .map_or(last, |offset| floor + offset)
}

/// Rewrite a line in visual order into reading order.
pub(crate) fn to_reading_order(text: &mut String) {
    let chars: Vec<char> = text.chars().collect();
    if let Some(order) = reading_order(&chars) {
        *text = order.into_iter().map(|at| chars[at]).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::to_reading_order;

    fn read(visual: &str) -> String {
        let mut text = visual.to_string();
        to_reading_order(&mut text);
        text
    }

    fn mirror(text: &str) -> String {
        text.chars().rev().collect()
    }

    #[test]
    fn latin_text_is_left_alone() {
        assert_eq!(read("Total: 12.50 (net)"), "Total: 12.50 (net)");
    }

    #[test]
    fn a_hebrew_line_reads_from_the_right() {
        assert_eq!(read(&mirror("שלום עולם")), "שלום עולם");
    }

    #[test]
    fn numbers_and_latin_words_keep_their_own_direction() {
        let visual = format!("{} Aliya Pro 12.50 {}", mirror("עולם"), mirror("שלום"));
        assert_eq!(read(&visual), "שלום Aliya Pro 12.50 עולם");
        let numbers = format!("34 12 {}", mirror("שלום"));
        assert_eq!(read(&numbers), "שלום 12 34");
    }

    #[test]
    fn a_hebrew_phrase_inside_a_latin_line_turns_alone() {
        let visual = format!("The word {} means hello world", mirror("שלום רב"));
        assert_eq!(read(&visual), "The word שלום רב means hello world");
    }
}
