//! Accumulation of inline text into the text of one block.

use std::rc::Rc;

use unicode_normalization::UnicodeNormalization;

use crate::model::rtl::is_rtl_text;
use crate::model::{TextDirection, ValueOrigin};

use super::types::{HtmlRenderContext, HtmlWhitespaceMode};

/// Separation owed before the next text, strongest last. It is written only
/// when text follows, so blocks never start or end with one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    #[default]
    None,
    /// A space, only if words would otherwise run together.
    Word,
    Space,
    Line,
}

/// A hyperlink being walked. `serial` tells apart neighbouring links that
/// share a target.
#[derive(Debug, Clone)]
pub(super) struct ActiveLink {
    pub serial: u32,
    pub url: Rc<str>,
}

#[derive(Debug)]
struct LinkSpan {
    link: ActiveLink,
    start: usize,
    end: usize,
}

#[derive(Debug, Default)]
pub(super) struct TextCollector {
    buffer: String,
    gap: Gap,
    links: Vec<LinkSpan>,
    has_text_outside_links: bool,
}

/// A link in a finished text.
#[derive(Debug, Clone)]
pub(super) struct TextLink {
    pub url: Rc<str>,
    /// The words it is set on, `None` for the whole text.
    pub text: Option<String>,
}

/// The finished content of a block.
#[derive(Debug)]
pub(super) struct CollectedText {
    text: String,
    links: Vec<LinkSpan>,
    /// Whether every word belongs to a link, as in a navigation bar.
    pub is_only_links: bool,
}

impl TextCollector {
    pub fn push(&mut self, text: &str, mode: HtmlWhitespaceMode, link: Option<&ActiveLink>) {
        match mode {
            HtmlWhitespaceMode::Preserve => self.append(text, link),
            HtmlWhitespaceMode::Collapse => self.push_collapsed(text, link),
            HtmlWhitespaceMode::PreserveLineBreaks => {
                for (index, line) in text.split(['\n', '\r']).enumerate() {
                    if index > 0 {
                        self.block_break();
                    }
                    self.push_collapsed(line, link);
                }
            }
        }
    }

    fn push_collapsed(&mut self, text: &str, link: Option<&ActiveLink>) {
        if text.starts_with(char::is_whitespace) {
            self.request(Gap::Space);
        }
        let mut words = text.split_whitespace();
        let Some(first) = words.next() else {
            return;
        };
        self.append(first, link);
        for word in words {
            self.gap = Gap::Space;
            self.append(word, link);
        }
        if text.ends_with(char::is_whitespace) {
            self.gap = Gap::Space;
        }
    }

    fn append(&mut self, text: &str, link: Option<&ActiveLink>) {
        let Some(next) = text.chars().next() else {
            return;
        };
        if let (Some(link), Some(previous)) = (link, self.links.last())
            && previous.end == self.buffer.len()
            && previous.link.url != link.url
        {
            self.request(Gap::Word);
        }
        self.close_gap(next);
        let start = self.buffer.len();
        self.buffer.push_str(text);
        let end = self.buffer.len();
        match link {
            None => self.has_text_outside_links |= !text.trim_start().is_empty(),
            Some(link) => match self.links.last_mut() {
                Some(span) if span.link.serial == link.serial => span.end = end,
                _ => self.links.push(LinkSpan {
                    link: link.clone(),
                    start,
                    end,
                }),
            },
        }
    }

    fn close_gap(&mut self, next: char) {
        let gap = std::mem::take(&mut self.gap);
        let Some(last) = self.buffer.chars().next_back() else {
            return;
        };
        match gap {
            Gap::None => {}
            Gap::Word if last.is_alphanumeric() && next.is_alphanumeric() => self.buffer.push(' '),
            Gap::Word => {}
            Gap::Space if !last.is_whitespace() => self.buffer.push(' '),
            Gap::Space => {}
            Gap::Line if last != '\n' => self.buffer.push('\n'),
            Gap::Line => {}
        }
    }

    fn request(&mut self, gap: Gap) {
        self.gap = self.gap.max(gap);
    }

    /// Separate what follows as a control rendered in its own box would be.
    pub fn word_break(&mut self) {
        self.request(Gap::Word);
    }

    /// Start a new line, unless nothing precedes or follows it.
    pub fn block_break(&mut self) {
        self.request(Gap::Line);
    }

    /// An explicit `<br>`.
    pub fn line_break(&mut self, mode: HtmlWhitespaceMode) {
        if mode == HtmlWhitespaceMode::Preserve {
            self.append("\n", None);
        } else {
            self.block_break();
        }
    }

    pub fn is_blank(&self) -> bool {
        self.buffer.chars().all(char::is_whitespace)
    }

    /// Take the content, leaving the collector ready for the next block.
    pub fn take(&mut self) -> Option<CollectedText> {
        let is_blank = self.is_blank();
        let taken = std::mem::take(self);
        (!is_blank).then_some(CollectedText {
            text: taken.buffer,
            links: taken.links,
            is_only_links: !taken.has_text_outside_links,
        })
    }
}

impl CollectedText {
    pub fn into_text(self) -> (String, Vec<TextLink>) {
        let Self { text, links, .. } = self;
        let whole = text.trim();
        let links = links
            .into_iter()
            .filter_map(|span| {
                let label = text[span.start..span.end].trim();
                (!label.is_empty()).then(|| TextLink {
                    url: span.link.url,
                    text: (label != whole).then(|| normalize(label.to_string())),
                })
            })
            .collect();
        (normalize(text), links)
    }

    pub fn into_links(self) -> impl Iterator<Item = (String, Rc<str>)> {
        let Self { text, links, .. } = self;
        links.into_iter().filter_map(move |span| {
            let label = text[span.start..span.end].trim();
            (!label.is_empty()).then(|| (normalize(label.to_string()), span.link.url))
        })
    }
}

fn normalize(text: String) -> String {
    if text.is_ascii() {
        text
    } else {
        text.nfc().collect()
    }
}

pub(super) fn resolve_text_direction(
    context: &HtmlRenderContext,
    text: &str,
) -> (TextDirection, ValueOrigin) {
    if context.text_direction != TextDirection::TopToBottom
        && context.auto_direction
        && let Some(inferred) = infer_text_direction_from_text(text)
    {
        return (inferred, ValueOrigin::Estimated);
    }

    (context.text_direction, context.text_direction_origin)
}

fn infer_text_direction_from_text(text: &str) -> Option<TextDirection> {
    let mut saw_rtl = false;
    let mut saw_ltr = false;

    for ch in text.chars() {
        if is_rtl_text(ch as u32) {
            saw_rtl = true;
        } else if ch.is_alphabetic() {
            saw_ltr = true;
        }
    }

    match (saw_ltr, saw_rtl) {
        (true, true) => Some(TextDirection::Mixed),
        (true, false) => Some(TextDirection::LeftToRight),
        (false, true) => Some(TextDirection::RightToLeft),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_text_direction_is_inferred() {
        let context = HtmlRenderContext {
            auto_direction: true,
            ..HtmlRenderContext::default()
        };
        assert_eq!(
            resolve_text_direction(&context, "hello שלום"),
            (TextDirection::Mixed, ValueOrigin::Estimated)
        );
    }

    #[test]
    fn a_control_boundary_separates_words_but_not_punctuation() {
        let mut text = TextCollector::default();
        for (word, broken) in [("Save", true), ("Quit", true), (".", false)] {
            text.push(word, HtmlWhitespaceMode::Collapse, None);
            if broken {
                text.word_break();
            }
        }
        assert_eq!(text.take().unwrap().into_text().0, "Save Quit.");
    }
}
