// SPDX-License-Identifier: Apache-2.0

//! Text of a SpreadsheetML string item (`CT_Rst`, ECMA-376-1 §18.4.8).
//!
//! Shared strings, inline strings and comment bodies share one content model:
//! a `<t>`, or runs `<r><t>…</t></r>`, plus optional `<rPh>` phonetic guides.
//! Only `<t>` outside `<rPh>` is cell text. Layout whitespace between elements
//! is not content, and the phonetic guide repeats the reading of characters
//! that are already there.

use quick_xml::events::BytesRef;

use crate::formats::xml_utils::resolve_general_ref;

/// Accumulates the visible text of one string item from its XML events.
#[derive(Debug, Default)]
pub(super) struct RichText {
    in_text: bool,
    phonetic_depth: u32,
    text: String,
}

impl RichText {
    pub(super) fn start(&mut self, local_name: &str) {
        match local_name {
            "rPh" => self.phonetic_depth += 1,
            "t" => self.in_text = self.phonetic_depth == 0,
            _ => {}
        }
    }

    pub(super) fn end(&mut self, local_name: &str) {
        match local_name {
            "rPh" => self.phonetic_depth = self.phonetic_depth.saturating_sub(1),
            "t" => self.in_text = false,
            _ => {}
        }
    }

    pub(super) fn text(&mut self, text: &str) {
        if self.in_text {
            self.text.push_str(text);
        }
    }

    pub(super) fn reference(&mut self, reference: &BytesRef<'_>) {
        if self.in_text {
            self.text.extend(resolve_general_ref(reference));
        }
    }

    /// Return the text collected so far and start over.
    pub(super) fn take(&mut self) -> String {
        unescape_xstring(std::mem::take(self).text)
    }
}

/// Decode the `_xHHHH_` escapes of an `ST_Xstring` (ECMA-376-1 §22.9.2.19).
///
/// They stand for characters XML cannot carry, and Excel also writes them for
/// carriage returns. A literal `_x000D_` is itself escaped, as `_x005F_x000D_`.
pub(super) fn unescape_xstring(text: String) -> String {
    if !text.contains("_x") {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find("_x") {
        let decoded = rest
            .get(at + 2..at + 7)
            .and_then(|code| code.strip_suffix('_'))
            .filter(|code| code.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|code| char::from_u32(u32::from_str_radix(code, 16).ok()?));
        let (end, next) = if decoded.is_some() {
            (at, at + 7)
        } else {
            (at + 2, at + 2)
        };
        out.push_str(&rest[..end]);
        out.extend(decoded);
        rest = &rest[next..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xstring_escapes() {
        for (stored, shown) in [
            ("a_x000D_b", "a\rb"),
            ("_x005F_x000D_", "_x000D_"),
            ("_x00e9_t_x00E9_", "été"),
            ("max_x_y _xZZZZ_ _x12", "max_x_y _xZZZZ_ _x12"),
            ("_xD800_é_x", "_xD800_é_x"),
        ] {
            assert_eq!(unescape_xstring(stored.to_string()), shown);
        }
    }
}
