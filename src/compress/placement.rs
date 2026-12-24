//! Finds where, and how large, a document paints its images.
//!
//! The pixels an image needs depend on the size it is shown at: 2000 pixels
//! are few across a poster and many across a stamp. Only what pages paint is
//! measured. An image met nowhere (in a pattern, in an annotation) has no
//! known size and is left alone.

use std::collections::HashMap;

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId};

/// How the pages use an image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Placement {
    /// Largest size it is painted at, in inches.
    pub(super) width: f64,
    pub(super) height: f64,
    /// Never painted through transparency or a blend mode.
    pub(super) opaque: bool,
}

/// Work allowed for one document: forms may paint each other many times over.
const MAX_OPERATIONS: usize = 20_000_000;
const MAX_CONTENT_BYTES: usize = 256 << 20;
const MAX_FORM_DEPTH: usize = 12;

/// Measure every image painted by the pages.
///
/// `None` if the walk had to be cut short: the sizes found so far might not
/// be the largest.
pub(super) fn placements(document: &Document) -> Option<HashMap<ObjectId, Placement>> {
    let mut walk = Walk {
        document,
        found: HashMap::new(),
        budget: MAX_OPERATIONS,
    };
    for page in document.page_iter() {
        let content = document
            .get_page_content_with_limit(page, MAX_CONTENT_BYTES)
            .ok()?;
        let unit = inherited(document, page, b"UserUnit")
            .and_then(|unit| unit.as_float_f64().ok())
            .unwrap_or(1.0);
        let resources = inherited(document, page, b"Resources").and_then(|r| r.as_dict().ok());
        let state = State {
            matrix: [unit, 0.0, 0.0, unit, 0.0, 0.0],
            opaque: true,
        };
        walk.content(&content, resources, state, 0)?;
    }
    Some(walk.found)
}

/// An attribute of a page, or of the closest page tree node that has it.
fn inherited<'a>(document: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut node = document.get_dictionary(page).ok()?;
    for _ in 0..64 {
        if let Ok(value) = node.get_deref(key, document) {
            return Some(value);
        }
        node = node.get_deref(b"Parent", document).ok()?.as_dict().ok()?;
    }
    None
}

#[derive(Clone, Copy)]
struct State {
    matrix: [f64; 6],
    opaque: bool,
}

struct Walk<'a> {
    document: &'a Document,
    found: HashMap<ObjectId, Placement>,
    budget: usize,
}

impl<'a> Walk<'a> {
    fn content(
        &mut self,
        content: &[u8],
        resources: Option<&'a Dictionary>,
        mut state: State,
        depth: usize,
    ) -> Option<()> {
        // Reading every operation of a page takes long. Most pages of text
        // paint no image, nor any form that could.
        let paints = content.windows(2).any(|name| name == b"Do")
            && resources.is_some_and(|r| r.has(b"XObject"));
        if !paints {
            return Some(());
        }
        let content = Content::decode(content).ok()?;
        self.budget = self.budget.checked_sub(content.operations.len())?;
        let mut saved = Vec::new();
        for operation in &content.operations {
            let operands = &operation.operands;
            match operation.operator.as_str() {
                "q" => saved.push(state),
                "Q" => state = saved.pop().unwrap_or(state),
                "cm" => state.matrix = multiply(&matrix(operands)?, &state.matrix),
                "gs" => {
                    if let Some(settings) = self.resource(resources, b"ExtGState", operands) {
                        state.opaque &= self.is_opaque(settings.as_dict().ok()?);
                    }
                }
                "Do" => {
                    self.paint(resources, operands, state, depth)?;
                }
                _ => {}
            }
        }
        Some(())
    }

    fn paint(
        &mut self,
        resources: Option<&'a Dictionary>,
        operands: &[Object],
        mut state: State,
        depth: usize,
    ) -> Option<()> {
        let reference = resources
            .and_then(|r| self.category(r, b"XObject"))
            .and_then(|objects| objects.get(operands.first()?.as_name().ok()?).ok());
        let Some(id) = reference.and_then(|r| r.as_reference().ok()) else {
            return Some(());
        };
        let Ok(stream) = self.document.get_object(id).and_then(Object::as_stream) else {
            return Some(());
        };
        match stream.dict.get(b"Subtype").and_then(Object::as_name) {
            Ok(b"Image") => {
                let [a, b, c, d, ..] = state.matrix;
                let (width, height) = (a.hypot(b) / 72.0, c.hypot(d) / 72.0);
                let placement = self.found.entry(id).or_insert(Placement {
                    width,
                    height,
                    opaque: true,
                });
                placement.width = placement.width.max(width);
                placement.height = placement.height.max(height);
                placement.opaque &= state.opaque;
            }
            Ok(b"Form") if depth < MAX_FORM_DEPTH => {
                if let Ok(own) = stream.dict.get_deref(b"Matrix", self.document) {
                    state.matrix = multiply(&matrix(own.as_array().ok()?)?, &state.matrix);
                }
                let own = stream.dict.get_deref(b"Resources", self.document).ok();
                let content = stream
                    .get_plain_content_with_limit(MAX_CONTENT_BYTES)
                    .ok()?;
                self.content(
                    &content,
                    own.and_then(|r| r.as_dict().ok()).or(resources),
                    state,
                    depth + 1,
                )?;
            }
            Ok(b"Form") => return None,
            _ => {}
        }
        Some(())
    }

    fn category(&self, resources: &'a Dictionary, name: &[u8]) -> Option<&'a Dictionary> {
        resources
            .get_deref(name, self.document)
            .ok()?
            .as_dict()
            .ok()
    }

    fn resource(
        &self,
        resources: Option<&'a Dictionary>,
        category: &[u8],
        operands: &[Object],
    ) -> Option<&'a Object> {
        let name = operands.first()?.as_name().ok()?;
        self.category(resources?, category)?
            .get_deref(name, self.document)
            .ok()
    }

    fn is_opaque(&self, settings: &Dictionary) -> bool {
        let value = |key: &[u8]| settings.get_deref(key, self.document).ok();
        value(b"ca").is_none_or(|alpha| alpha.as_float().is_ok_and(|alpha| alpha >= 1.0))
            && value(b"BM")
                .is_none_or(|mode| matches!(mode.as_name(), Ok(b"Normal" | b"Compatible")))
            && value(b"SMask").is_none_or(|mask| matches!(mask.as_name(), Ok(b"None")))
    }
}

fn matrix(operands: &[Object]) -> Option<[f64; 6]> {
    let mut matrix = [0.0; 6];
    for (value, operand) in matrix.iter_mut().zip(operands) {
        *value = operand.as_float_f64().ok()?;
    }
    (operands.len() == 6).then_some(matrix)
}

/// Apply `first`, then `second`.
fn multiply(first: &[f64; 6], second: &[f64; 6]) -> [f64; 6] {
    let [a, b, c, d, e, f] = *first;
    let [a2, b2, c2, d2, e2, f2] = *second;
    [
        a * a2 + b * c2,
        a * b2 + b * d2,
        c * a2 + d * c2,
        c * b2 + d * d2,
        e * a2 + f * c2 + e2,
        e * b2 + f * d2 + f2,
    ]
}
