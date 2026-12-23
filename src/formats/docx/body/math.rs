//! Linear text of Office Math equations.
//!
//! The characters of `m:t` alone turn ½ into "12" and x² into "x2". This keeps
//! the operators the layout stands for: "1/2", "x^2", "√(a+b)".

use quick_xml::events::BytesStart;

use crate::formats::xml_utils::attr;

/// Structures nested deeper than this contribute their characters only.
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Structure {
    Numerator,
    Denominator,
    Superscript,
    Subscript,
    /// The body of a structure that has other parts (`m:e`).
    Element,
    Radical,
    /// A large operator such as a sum, with its limits.
    Operator,
    Delimiter,
    /// Rows or stacked equations.
    Rows,
    Row,
    Function,
    LowerLimit,
    UpperLimit,
    Limit,
}

impl Structure {
    fn of_element(name: &str) -> Option<Self> {
        Some(match name {
            "num" => Self::Numerator,
            "den" => Self::Denominator,
            "sup" => Self::Superscript,
            "sub" => Self::Subscript,
            "e" => Self::Element,
            "rad" => Self::Radical,
            "nary" => Self::Operator,
            "d" => Self::Delimiter,
            "m" | "eqArr" => Self::Rows,
            "mr" => Self::Row,
            "func" => Self::Function,
            "limLow" => Self::LowerLimit,
            "limUpp" => Self::UpperLimit,
            "lim" => Self::Limit,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
struct Frame {
    structure: Structure,
    /// Where its text starts in the output.
    start: usize,
    parts: u32,
    /// Operator sign, or the opening and closing delimiters.
    sign: Option<String>,
    closing: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct MathText {
    text: String,
    frames: Vec<Frame>,
    ignored_depth: u32,
}

impl MathText {
    pub(super) fn push(&mut self, text: &str) {
        self.text.push_str(text);
    }

    pub(super) fn into_text(self) -> String {
        self.text
    }

    pub(super) fn open(&mut self, name: &str, e: &BytesStart<'_>) {
        if let Some(frame) = self.frames.last_mut() {
            match name {
                "chr" | "begChr" => frame.sign = Some(attr(e, "val").unwrap_or_default()),
                "endChr" => frame.closing = Some(attr(e, "val").unwrap_or_default()),
                _ => {}
            }
        }
        let Some(structure) = Structure::of_element(name) else {
            return;
        };
        if self.frames.len() >= MAX_DEPTH {
            self.ignored_depth += 1;
            return;
        }
        if let Some(parent) = self.frames.last_mut() {
            separate(&mut self.text, parent, structure);
            parent.parts += 1;
        }
        self.frames.push(Frame {
            structure,
            start: self.text.len(),
            parts: 0,
            sign: None,
            closing: None,
        });
    }

    pub(super) fn close(&mut self, name: &str) {
        if Structure::of_element(name).is_none() {
            return;
        }
        if self.ignored_depth > 0 {
            self.ignored_depth -= 1;
            return;
        }
        let Some(frame) = self.frames.pop() else {
            return;
        };
        let parent = self.frames.last().map(|parent| parent.structure);
        let operator = match (frame.structure, parent) {
            (Structure::Numerator, _) => "",
            (Structure::Denominator, _) => "/",
            (Structure::Superscript, _) | (Structure::Limit, Some(Structure::UpperLimit)) => "^",
            (Structure::Subscript, _) | (Structure::Limit, Some(Structure::LowerLimit)) => "_",
            (Structure::Element, Some(Structure::Radical)) => "√",
            (Structure::Delimiter, _) => {
                self.text.push_str(frame.closing.as_deref().unwrap_or(")"));
                return;
            }
            _ => return,
        };
        let operand = &self.text[frame.start..];
        if operand.is_empty() {
            return;
        }
        let is_atom = operand.chars().nth(1).is_none()
            || operand.chars().all(|c| c.is_ascii_digit() || c == '.');
        if is_atom {
            self.text.insert_str(frame.start, operator);
        } else {
            self.text.insert_str(frame.start, &format!("{operator}("));
            self.text.push(')');
        }
    }
}

/// Write what stands before the next part of `parent`.
fn separate(text: &mut String, parent: &Frame, part: Structure) {
    let is_first = parent.parts == 0;
    match parent.structure {
        Structure::Delimiter if is_first => {
            text.push_str(parent.sign.as_deref().unwrap_or("("));
        }
        Structure::Delimiter => text.push('|'),
        Structure::Operator => {
            if is_first {
                text.push_str(parent.sign.as_deref().unwrap_or("∫"));
            }
            if part == Structure::Element {
                text.push(' ');
            }
        }
        Structure::Rows if !is_first => text.push_str("; "),
        Structure::Row if !is_first => text.push_str(", "),
        Structure::Function => text.push(' '),
        _ => {}
    }
}
