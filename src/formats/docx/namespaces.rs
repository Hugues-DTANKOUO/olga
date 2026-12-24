//! Which vocabulary an element of a DOCX part belongs to.

use quick_xml::events::{BytesEnd, BytesStart};
use quick_xml::name::PrefixDeclaration;

use crate::formats::xml_utils::attr_value;

/// The vocabularies the body parser tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Space {
    Word,
    Math,
    /// Markup compatibility: `mc:AlternateContent` and its branches.
    Compat,
    /// Any other vocabulary whose content this decoder reads.
    Understood,
    Unknown,
}

impl Space {
    fn of_uri(uri: &str) -> Self {
        match uri {
            "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            | "http://purl.oclc.org/ooxml/wordprocessingml/main" => Self::Word,
            "http://schemas.openxmlformats.org/officeDocument/2006/math"
            | "http://purl.oclc.org/ooxml/officeDocument/math" => Self::Math,
            "http://schemas.openxmlformats.org/markup-compatibility/2006" => Self::Compat,
            // Extensions whose content is ordinary Word markup. Others, such as
            // ink or extended symbols, are readable in their fallback only.
            "http://schemas.microsoft.com/office/word/2010/wordml"
            | "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas"
            | "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing"
            | "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"
            | "http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
            | "http://schemas.microsoft.com/office/word/2012/wordml"
            | "http://schemas.microsoft.com/office/word/2012/wordprocessingDrawing"
            | "http://schemas.microsoft.com/office/drawing/2010/main"
            | "urn:schemas-microsoft-com:vml" => Self::Understood,
            _ if uri.starts_with("http://schemas.openxmlformats.org/")
                || uri.starts_with("http://purl.oclc.org/ooxml/") =>
            {
                Self::Understood
            }
            _ => Self::Unknown,
        }
    }

    /// What a prefix conventionally means, for parts that declare nothing.
    fn of_undeclared_prefix(prefix: &str) -> Self {
        match prefix {
            "" | "w" => Self::Word,
            "m" => Self::Math,
            "mc" => Self::Compat,
            "a" | "a14" | "pic" | "v" | "w14" | "w15" | "wp" | "wp14" | "wpc" | "wpg" | "wps" => {
                Self::Understood
            }
            _ => Self::Unknown,
        }
    }
}

struct Binding {
    depth: u32,
    prefix: String,
    space: Space,
}

/// The namespace declarations in scope while a part is read.
#[derive(Default)]
pub(super) struct Namespaces {
    depth: u32,
    bindings: Vec<Binding>,
}

impl Namespaces {
    /// Enter an element and tell its vocabulary.
    pub(super) fn open(&mut self, e: &BytesStart<'_>) -> Space {
        self.depth += 1;
        if e.contains("xmlns") {
            self.declare(e);
        }
        self.of_prefix(e.name().prefix().map_or("", |prefix| prefix.into_inner()))
    }

    /// Leave an element and tell its vocabulary.
    pub(super) fn close(&mut self, e: &BytesEnd<'_>) -> Space {
        let space = self.of_prefix(e.name().prefix().map_or("", |prefix| prefix.into_inner()));
        while self.bindings.last().is_some_and(|b| b.depth == self.depth) {
            self.bindings.pop();
        }
        self.depth = self.depth.saturating_sub(1);
        space
    }

    pub(super) fn of_prefix(&self, prefix: &str) -> Space {
        self.bindings
            .iter()
            .rfind(|binding| binding.prefix == prefix)
            .map_or_else(
                || Space::of_undeclared_prefix(prefix),
                |binding| binding.space,
            )
    }

    fn declare(&mut self, e: &BytesStart<'_>) {
        for attr in e.attributes().flatten() {
            let prefix = match attr.key.as_namespace_binding() {
                Some(PrefixDeclaration::Default) => "",
                Some(PrefixDeclaration::Named(prefix)) => prefix,
                None => continue,
            };
            let space = Space::of_uri(&attr_value(&attr));
            // Lookups run for every element, so a declaration that changes
            // nothing is not worth a binding.
            if self.of_prefix(prefix) != space {
                self.bindings.push(Binding {
                    depth: self.depth,
                    prefix: prefix.to_string(),
                    space,
                });
            }
        }
    }
}
