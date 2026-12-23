//! Bounded walk into nested Form XObjects, shared by the vector-path and image
//! scanners. A form may invoke other forms, so a few kilobytes of PDF can
//! describe an exponential number of invocations: cycle detection alone does
//! not bound the work.

use pdf_oxide::PdfDocument;
use pdf_oxide::content::{Operator, parse_content_stream};
use pdf_oxide::object::{Object, ObjectRef};

use crate::error::{Warning, WarningKind};

use super::resources::resolve_object;

const MAX_FORM_DEPTH: usize = 24;
/// Decoded form bytes one page may cost, repeated invocations included.
const MAX_FORM_BYTES_PER_PAGE: usize = 64 * 1024 * 1024;
/// Charged per invocation on top of its bytes, so empty forms are not free.
const FORM_BASE_COST: usize = 4 * 1024;

pub(super) struct FormWalk {
    purpose: &'static str,
    page: u32,
    open: Vec<Option<ObjectRef>>,
    remaining: usize,
    truncated: bool,
}

pub(super) struct OpenForm {
    pub operators: Vec<Operator>,
    pub resources: Object,
}

impl FormWalk {
    pub(super) fn new(purpose: &'static str, page: u32) -> Self {
        Self {
            purpose,
            page,
            open: Vec::new(),
            remaining: MAX_FORM_BYTES_PER_PAGE,
            truncated: false,
        }
    }

    /// Decode and parse a form. Every `Some` must be paired with [`Self::leave`].
    pub(super) fn enter(
        &mut self,
        doc: &PdfDocument,
        xobject: &Object,
        xobject_ref: Option<ObjectRef>,
        parent_resources: &Object,
        warnings: &mut Vec<Warning>,
    ) -> Option<OpenForm> {
        if xobject_ref.is_some() && self.open.contains(&xobject_ref) {
            return None;
        }
        if self.open.len() >= MAX_FORM_DEPTH || self.remaining < FORM_BASE_COST {
            self.report_truncation(warnings);
            return None;
        }

        let dict = xobject.as_dict()?;
        let bytes = match xobject.decode_stream_data() {
            Ok(bytes) => bytes,
            Err(err) => {
                self.report_unreadable("decode", &err.to_string(), warnings);
                return None;
            }
        };
        let cost = bytes.len() + FORM_BASE_COST;
        if cost > self.remaining {
            self.remaining = 0;
            self.report_truncation(warnings);
            return None;
        }
        self.remaining -= cost;

        let operators = match parse_content_stream(&bytes) {
            Ok(operators) => operators,
            Err(err) => {
                self.report_unreadable("parse", &err.to_string(), warnings);
                return None;
            }
        };
        let resources = dict
            .get("Resources")
            .and_then(|resources| resolve_object(doc, resources))
            .unwrap_or_else(|| parent_resources.clone());

        self.open.push(xobject_ref);
        Some(OpenForm {
            operators,
            resources,
        })
    }

    pub(super) fn leave(&mut self) {
        self.open.pop();
    }

    fn report_truncation(&mut self, warnings: &mut Vec<Warning>) {
        if std::mem::replace(&mut self.truncated, true) {
            return;
        }
        warnings.push(Warning {
            kind: WarningKind::TruncatedContent,
            message: format!(
                "Form XObjects on this page nest too deeply or repeat too often; stopped {} early",
                self.purpose
            ),
            page: Some(self.page),
        });
    }

    fn report_unreadable(&self, step: &str, err: &str, warnings: &mut Vec<Warning>) {
        warnings.push(Warning {
            kind: WarningKind::PartialExtraction,
            message: format!(
                "Failed to {step} a Form XObject while {}: {err}",
                self.purpose
            ),
            page: Some(self.page),
        });
    }
}

/// Load and parse the page's own content stream.
pub(super) fn page_operators(
    doc: &PdfDocument,
    page: u32,
    purpose: &str,
    warnings: &mut Vec<Warning>,
) -> Option<Vec<Operator>> {
    let parsed = doc
        .get_page_content_data(page as usize)
        .and_then(|data| parse_content_stream(&data));
    match parsed {
        Ok(operators) => Some(operators),
        Err(err) => {
            warnings.push(Warning {
                kind: WarningKind::PartialExtraction,
                message: format!("Failed to read page content while {purpose}: {err}"),
                page: Some(page),
            });
            None
        }
    }
}
