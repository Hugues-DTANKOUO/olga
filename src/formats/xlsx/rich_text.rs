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
        std::mem::take(self).text
    }
}
