//! Glyphs into words.

use std::collections::HashMap;
use std::sync::Arc;

use pdf_oxide::layout::{FontWeight, TextChar};

use crate::formats::pdf::pages::{clean_font_name, is_bold_font, is_italic_font};

/// Glyphs further apart than this share of the line height belong to two
/// words. So do glyphs that jump back by as much: runs of two overlapping
/// table cells.
const WORD_GAP: f32 = 0.3;
/// Baselines closer than this share of the line height are one line.
const SAME_LINE: f32 = 0.5;

pub(super) struct Word {
    pub(super) text: String,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) is_bold: bool,
    pub(super) is_italic: bool,
    pub(super) link: Option<Arc<str>>,
    /// The file has a space glyph before or after the word. Which side matters:
    /// only a space on the boundary with a neighbour separates the two.
    space_before: bool,
    space_after: bool,
}

impl Word {
    /// Move to a frame where the content is one unit wide and high, with y
    /// pointing down. Heights are kept in the unit of widths, because words are
    /// told apart by comparing a horizontal gap with a height.
    pub(super) fn normalize(&mut self, min_x: f32, min_y: f32, width: f32, height: f32) {
        self.x = (self.x - min_x) / width;
        self.y = 1.0 - (self.y - min_y) / height;
        self.w /= width;
        self.h /= width;
    }
}

struct Font {
    /// Without the subset prefix: files split one face into several subsets.
    name: String,
    is_bold: bool,
    is_italic: bool,
}

/// The fonts of a document, and how much text is set in bold or italic.
#[derive(Default)]
pub(super) struct Fonts {
    by_name: HashMap<String, usize>,
    fonts: Vec<Font>,
    visible: usize,
    bold: usize,
    italic: usize,
}

impl Fonts {
    /// Whether three quarters of the text is bold, and italic: such a style is
    /// the normal one of the document rather than emphasis.
    pub(super) fn dominant_styles(&self) -> (bool, bool) {
        let dominates = |count: usize| self.visible > 0 && count * 4 >= self.visible * 3;
        (dominates(self.bold), dominates(self.italic))
    }

    fn intern(&mut self, name: &str) -> usize {
        if let Some(&id) = self.by_name.get(name) {
            return id;
        }
        let id = self.fonts.len();
        self.fonts.push(Font {
            name: clean_font_name(name),
            is_bold: is_bold_font(name),
            is_italic: is_italic_font(name),
        });
        self.by_name.insert(name.to_string(), id);
        id
    }

    fn style(&mut self, glyph: &TextChar) -> Style {
        let font = self.intern(&glyph.font_name);
        let is_bold = self.fonts[font].is_bold
            || matches!(
                glyph.font_weight,
                FontWeight::Bold | FontWeight::ExtraBold | FontWeight::Black | FontWeight::SemiBold
            );
        let is_italic = self.fonts[font].is_italic || glyph.is_italic;
        if !glyph.char.is_control() && glyph.char != ' ' {
            self.visible += 1;
            self.bold += usize::from(is_bold);
            self.italic += usize::from(is_italic);
        }
        Style {
            font,
            is_bold,
            is_italic,
        }
    }
}

#[derive(Clone, Copy)]
struct Style {
    font: usize,
    is_bold: bool,
    is_italic: bool,
}

/// Group glyphs, sorted from the top of the page down, into words.
///
/// Glyphs of a line are walked font by font. When a bold label runs into the
/// cell next to it, the glyphs of both overlap and going by position alone
/// would shuffle `homologation` and `2025` into `homologa2t0io2n5`. The words
/// a line is needlessly cut into are joined by [`merge_adjacent_words`].
pub(super) fn group_into_words(glyphs: &[TextChar], fonts: &mut Fonts) -> Vec<Word> {
    let mut styles: Vec<Style> = glyphs.iter().map(|glyph| fonts.style(glyph)).collect();

    // A space separates the words around it whatever font it is in, and some
    // typesetters use a font of its own for it. It goes with the glyph before.
    let mut last_visible: Option<usize> = None;
    for (index, glyph) in glyphs.iter().enumerate() {
        if glyph.char != ' ' {
            last_visible = Some(index);
        } else if let Some(last) = last_visible {
            let height = glyph.bbox.height.max(glyphs[last].bbox.height).max(1.0);
            if (glyph.origin_y - glyphs[last].origin_y).abs() < height * SAME_LINE {
                styles[index].font = styles[last].font;
            }
        }
    }

    let mut order: Vec<usize> = (0..glyphs.len())
        .filter(|&index| !glyphs[index].char.is_control())
        .collect();
    order.sort_by(|&a, &b| {
        let (font_a, font_b) = (styles[a].font, styles[b].font);
        (glyphs[b].origin_y.total_cmp(&glyphs[a].origin_y))
            .then_with(|| {
                if font_a == font_b {
                    return std::cmp::Ordering::Equal;
                }
                fonts.fonts[font_a].name.cmp(&fonts.fonts[font_b].name)
            })
            .then_with(|| glyphs[a].bbox.x.total_cmp(&glyphs[b].bbox.x))
    });

    let mut words = Vec::with_capacity(glyphs.len() / 5 + 1);
    let mut open: Option<OpenWord> = None;
    for index in order {
        let glyph = &glyphs[index];
        match &mut open {
            Some(word) if word.continues_with(glyph) => word.push(glyph, styles[index]),
            _ => {
                let started = OpenWord::start(glyph, styles[index]);
                words.extend(open.replace(started).and_then(OpenWord::finish));
            }
        }
    }
    words.extend(open.and_then(OpenWord::finish));
    words
}

struct OpenWord {
    text: String,
    x: f32,
    y: f32,
    right: f32,
    h: f32,
    glyphs: usize,
    bold: usize,
    italic: usize,
}

impl OpenWord {
    fn start(glyph: &TextChar, style: Style) -> Self {
        let mut word = Self {
            text: String::new(),
            x: glyph.bbox.x,
            y: glyph.origin_y,
            right: f32::MIN,
            h: 0.0,
            glyphs: 0,
            bold: 0,
            italic: 0,
        };
        word.push(glyph, style);
        word
    }

    fn continues_with(&self, glyph: &TextChar) -> bool {
        let gap = glyph.bbox.x - self.right;
        (glyph.origin_y - self.y).abs() < self.h.max(glyph.bbox.height) * SAME_LINE
            && gap.abs() <= self.h * WORD_GAP
    }

    fn push(&mut self, glyph: &TextChar, style: Style) {
        self.text.push(glyph.char);
        // The advance includes the character spacing of spaced out titles.
        let width = glyph.bbox.width.max(glyph.rendered_advance);
        self.right = self.right.max(glyph.bbox.x + width);
        self.h = self.h.max(glyph.bbox.height);
        self.glyphs += 1;
        self.bold += usize::from(style.is_bold);
        self.italic += usize::from(style.is_italic);
    }

    fn finish(self) -> Option<Word> {
        let text = self.text.trim();
        if text.is_empty() {
            return None;
        }
        Some(Word {
            text: text.to_string(),
            x: self.x,
            y: self.y,
            w: self.right - self.x,
            h: self.h,
            is_bold: self.bold * 2 >= self.glyphs,
            is_italic: self.italic * 2 >= self.glyphs,
            link: None,
            space_before: self.text.starts_with(' '),
            space_after: self.text.ends_with(' '),
        })
    }
}

/// Join the words of a line that no wider gap than between two glyphs keeps
/// apart: they were only cut because their fonts differ. Left alone, each
/// would be placed at its own column and show up with two spaces around it.
///
/// Expects normalized words.
pub(super) fn merge_adjacent_words(mut words: Vec<Word>, target_cols: usize) -> Vec<Word> {
    words.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
    let scale = (target_cols.saturating_sub(1) as f32).max(1.0);
    let column = |x: f32| (x * scale).round() as i64;

    let mut merged: Vec<Joined> = Vec::with_capacity(words.len());
    for word in words {
        let next = Joined::new(word);
        match merged.last_mut() {
            Some(last) if last.touches(&next) => {
                // Without a space glyph between them the words keep the
                // distance they have on the page, which aligns a run of
                // `label :` pairs.
                let spaces = if last.word.space_after || next.word.space_before {
                    1
                } else {
                    let gap = column(next.word.x) - column(last.word.x) - last.chars as i64;
                    gap.max(1) as usize
                };
                last.join(next, spaces);
            }
            _ => merged.push(next),
        }
    }
    merged.into_iter().map(|joined| joined.word).collect()
}

struct Joined {
    word: Word,
    /// Length of the text, spaces included.
    chars: usize,
    visible: usize,
    bold: usize,
    italic: usize,
}

impl Joined {
    fn new(word: Word) -> Self {
        let chars = word.text.chars().count();
        Self {
            chars,
            visible: chars,
            bold: if word.is_bold { chars } else { 0 },
            italic: if word.is_italic { chars } else { 0 },
            word,
        }
    }

    fn touches(&self, next: &Self) -> bool {
        let h = self.word.h.max(next.word.h);
        let gap = next.word.x - (self.word.x + self.word.w);
        (self.word.y - next.word.y).abs() < h * SAME_LINE && gap.abs() <= h * WORD_GAP
    }

    fn join(&mut self, next: Self, spaces: usize) {
        self.word.text.extend(std::iter::repeat_n(' ', spaces));
        self.word.text.push_str(&next.word.text);
        self.word.w = next.word.x + next.word.w - self.word.x;
        self.word.h = self.word.h.max(next.word.h);
        self.word.space_after = next.word.space_after;
        self.word.link = self.word.link.take().or(next.word.link);
        self.chars += spaces + next.chars;
        self.visible += next.visible;
        self.bold += next.bold;
        self.italic += next.italic;
        self.word.is_bold = self.bold * 2 >= self.visible;
        self.word.is_italic = self.italic * 2 >= self.visible;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_oxide::geometry::Rect;

    fn glyph(char: char, x: f32, y: f32, width: f32, height: f32, font: &str) -> TextChar {
        TextChar {
            char,
            bbox: Rect {
                x,
                y,
                width,
                height,
            },
            origin_y: y,
            font_name: font.to_string(),
            ..TextChar::default()
        }
    }

    fn words(glyphs: &[TextChar]) -> Vec<Word> {
        group_into_words(glyphs, &mut Fonts::default())
    }

    #[test]
    fn overlapping_cells_in_two_fonts_stay_apart() {
        let glyphs: Vec<TextChar> = "t2i0o2n5"
            .chars()
            .enumerate()
            .map(|(i, char)| {
                let font = if i % 2 == 0 {
                    "AAAAAA+DejaVuSans-Bold"
                } else {
                    "AAAAAA+DejaVuSans"
                };
                glyph(char, 10.0 + i as f32, 485.0, 1.8, 8.0, font)
            })
            .collect();
        let mut found: Vec<(String, bool)> = words(&glyphs)
            .into_iter()
            .map(|word| (word.text, word.is_bold))
            .collect();
        found.sort();
        assert_eq!(found, [("2025".into(), false), ("tion".into(), true)]);
    }

    #[test]
    fn a_space_in_a_font_of_its_own_still_separates() {
        let body = "TOUDBK+Myriad-Roman";
        let glyphs = [
            glyph('s', 319.50, 601.68, 3.85, 9.72, body),
            glyph('.', 323.35, 601.68, 2.01, 9.72, body),
            glyph(' ', 325.42, 601.68, 1.88, 9.72, "R8604"),
            glyph('T', 327.25, 601.68, 4.83, 9.72, body),
            glyph('h', 332.07, 601.68, 5.40, 9.72, body),
            glyph('e', 337.53, 601.68, 4.87, 9.72, body),
        ];
        let found: Vec<String> = words(&glyphs).into_iter().map(|word| word.text).collect();
        assert_eq!(found, ["s. The"]);
    }

    #[test]
    fn a_run_in_one_font_is_one_word() {
        let glyphs: Vec<TextChar> = "hello"
            .chars()
            .enumerate()
            .map(|(i, char)| glyph(char, 10.0 + i as f32 * 5.0, 100.0, 5.0, 8.0, "Helvetica"))
            .collect();
        let found = words(&glyphs);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, "hello");
        assert!(!found[0].is_bold);
    }
}
