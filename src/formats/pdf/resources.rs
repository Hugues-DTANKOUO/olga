use std::collections::HashMap;

use pdf_oxide::PdfDocument;
use pdf_oxide::object::{Object, ObjectRef};

/// A page dictionary with its inheritable attributes (/Resources, /MediaBox,
/// /CropBox, /Rotate) merged in, and its /Resources resolved.
pub(crate) struct PageObjects {
    pub dict: HashMap<String, Object>,
    pub resources: Object,
}

/// Load one page through pdf_oxide, which walks the page tree once, guards it
/// against cycles and shared nodes, and caches every page it finds.
pub(crate) fn load_page(doc: &PdfDocument, page_idx: usize) -> Result<PageObjects, String> {
    let page = doc.get_page(page_idx).map_err(|err| err.to_string())?;
    let Object::Dictionary(dict) = page else {
        return Err(format!("page object {page_idx} is not a dictionary"));
    };
    let resources = dict
        .get("Resources")
        .and_then(|resources| resolve_object(doc, resources))
        .unwrap_or_else(|| Object::Dictionary(HashMap::new()));
    Ok(PageObjects { dict, resources })
}

pub(super) fn resolve_marked_content_properties(
    doc: &PdfDocument,
    properties: &Object,
    resources: &Object,
) -> Option<Object> {
    match properties {
        Object::Name(name) => resolve_named_resource_entry(doc, resources, "Properties", name)
            .map(|(object, _)| object),
        _ => resolve_object(doc, properties),
    }
}

pub(super) fn resolve_named_xobject(
    doc: &PdfDocument,
    resources: &Object,
    name: &str,
) -> Option<(Object, Option<ObjectRef>)> {
    resolve_named_resource_entry(doc, resources, "XObject", name)
}

pub(crate) fn resolve_object(doc: &PdfDocument, object: &Object) -> Option<Object> {
    match object.as_reference() {
        Some(reference) => doc.load_object(reference).ok(),
        None => Some(object.clone()),
    }
}

fn resolve_named_resource_entry(
    doc: &PdfDocument,
    resources: &Object,
    category: &str,
    name: &str,
) -> Option<(Object, Option<ObjectRef>)> {
    let resources_dict = resources.as_dict()?;
    let category_obj = resources_dict.get(category)?;
    let resolved_category = resolve_object(doc, category_obj)?;
    let category_dict = resolved_category.as_dict()?;
    let entry = category_dict.get(name)?;
    let reference = entry.as_reference();
    let resolved_entry = resolve_object(doc, entry)?;
    Some((resolved_entry, reference))
}
