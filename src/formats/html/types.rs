//! Internal types shared by the HTML DOM walk.

use std::collections::HashSet;
use std::rc::Rc;

use crate::error::{Warning, WarningKind};
use crate::model::{TextDirection, ValueOrigin};

/// Supported whitespace handling modes for the HTML rendered subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HtmlWhitespaceMode {
    /// Collapse runs of whitespace into a single space.
    #[default]
    Collapse,
    /// Preserve spaces and line breaks.
    Preserve,
    /// Collapse spaces but preserve explicit line breaks.
    PreserveLineBreaks,
}

/// Effective rendering context inherited during DOM traversal.
#[derive(Debug, Clone)]
pub(crate) struct HtmlRenderContext {
    pub lang: Option<Rc<str>>,
    pub lang_origin: Option<ValueOrigin>,
    pub text_direction: TextDirection,
    pub text_direction_origin: ValueOrigin,
    pub auto_direction: bool,
    pub whitespace_mode: HtmlWhitespaceMode,
    pub list_ordered_hint: Option<bool>,
}

impl Default for HtmlRenderContext {
    fn default() -> Self {
        Self {
            lang: None,
            lang_origin: None,
            text_direction: TextDirection::LeftToRight,
            text_direction_origin: ValueOrigin::Synthetic,
            auto_direction: false,
            whitespace_mode: HtmlWhitespaceMode::Collapse,
            list_ordered_hint: None,
        }
    }
}

/// Collects warnings, reporting each distinct limitation once per document.
#[derive(Debug, Default)]
pub(crate) struct Reporter {
    pub warnings: Vec<Warning>,
    seen: HashSet<String>,
}

impl Reporter {
    pub fn once(&mut self, kind: WarningKind, key: String, message: impl FnOnce() -> String) {
        if self.seen.insert(key) {
            self.push(kind, message());
        }
    }

    pub fn push(&mut self, kind: WarningKind, message: String) {
        self.warnings.push(Warning {
            kind,
            message,
            page: Some(0),
        });
    }
}
