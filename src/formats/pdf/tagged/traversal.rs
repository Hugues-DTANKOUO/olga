use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use pdf_oxide::structure::{StructChild, StructElem, StructTreeRoot, StructType};

use super::semantics::{
    allocate_cell_context, block_semantic_for, content_metadata_for,
    extract_language_from_attributes, image_alt_text_for, link_hint_for, list_context_for,
    section_end_hint_for, section_start_hint_for,
};
use super::*;

/// Deeper sections are read as part of the ones that hold them.
const MAX_SECTION_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct TaggedSupportSummary {
    pub(super) alt_text_without_mcid: u32,
    pub(super) expansion_without_mcid: u32,
    pub(super) actual_text_without_mcid: u32,
    pub(super) object_ref_count: u32,
}

pub(super) fn build_tagged_pdf_context(
    struct_tree: &StructTreeRoot,
    use_structure_reading_order: bool,
) -> (TaggedPdfContext, TaggedSupportSummary) {
    let mut page_contexts = HashMap::new();
    let outline = Outline::new(&struct_tree.root_elements);
    let mut state = TraversalState::default();
    let mut summary = TaggedSupportSummary::default();

    for root in &struct_tree.root_elements {
        traverse_structure_element(
            root,
            &outline,
            &mut state,
            None,
            &mut page_contexts,
            &mut summary,
        );
    }

    (
        TaggedPdfContext {
            page_contexts,
            use_structure_reading_order,
        },
        summary,
    )
}

fn traverse_structure_element(
    elem: &StructElem,
    outline: &Outline,
    state: &mut TraversalState,
    inherited_lang: Option<String>,
    page_contexts: &mut HashMap<u32, TaggedPageContext>,
    summary: &mut TaggedSupportSummary,
) {
    let node = &outline.nodes[state.next_node];
    state.next_node += 1;
    let contents = &outline.contents[node.contents.clone()];

    let pushed_block = block_semantic_for(&elem.struct_type);
    if let Some(block) = pushed_block {
        state.block_stack.push(block);
    }

    let pushed_list = if matches!(elem.struct_type, StructType::L) {
        state
            .list_stack
            .push(list_context_for(elem, state.list_stack.len()));
        true
    } else {
        false
    };

    let previous_list_item = if matches!(elem.struct_type, StructType::LI) {
        let previous = state.active_list_item;
        state.active_list_item = state.list_stack.last().copied();
        previous
    } else {
        None
    };

    let pushed_link = if let Some(link_hint) = link_hint_for(elem) {
        state.link_stack.push(link_hint);
        true
    } else {
        false
    };

    let pushed_table = matches!(elem.struct_type, StructType::Table);
    if pushed_table {
        state.table_stack.push(TableState::new(state.table_count));
        state.table_count += 1;
    }

    let previous_row = if matches!(elem.struct_type, StructType::TR) {
        state.table_stack.last_mut().and_then(|table| {
            let previous = table.current_row;
            table.current_row = Some(RowState {
                row: table.next_row,
                next_col: 0,
            });
            table.next_row += 1;
            previous
        })
    } else {
        None
    };

    let previous_cell = state.active_cell;
    if matches!(elem.struct_type, StructType::TH | StructType::TD) {
        state.active_cell = allocate_cell_context(elem, state.table_stack.last_mut());
    }
    let unwind_state = TraversalUnwindState {
        pushed_block,
        pushed_list,
        pushed_link,
        previous_list_item,
        pushed_table,
        previous_row,
        previous_cell,
    };

    let current_lang = extract_language_from_attributes(&elem.attributes).or(inherited_lang);
    let image_alt_text = image_alt_text_for(elem);
    let actual_text = normalize_text_value(elem.actual_text.as_deref());
    let expansion_text = normalize_text_value(elem.expansion.as_deref());
    let metadata = content_metadata_for(
        state,
        current_lang.clone(),
        expansion_text.clone(),
        elem.source_role.as_deref(),
    );
    // Those of a table or a list are part of it.
    let can_open_section = state.section_depth < MAX_SECTION_DEPTH
        && state.table_stack.is_empty()
        && state.list_stack.is_empty();
    if can_open_section && let Some(start_hint) = section_start_hint_for(elem) {
        state.section_depth += 1;
        push_page_scoped_reading_item(
            page_contexts,
            node.first_page,
            TaggedReadingItem::StructuralStart { hint: start_hint },
        );
    }

    if expansion_text.is_some()
        && image_alt_text.is_none()
        && actual_text.is_none()
        && contents.is_empty()
    {
        summary.expansion_without_mcid += 1;
    }

    if let Some(alt_text) = image_alt_text {
        if contents.is_empty() {
            summary.alt_text_without_mcid += 1;
            if expansion_text.is_some() {
                summary.expansion_without_mcid += 1;
            }
        } else {
            for (page, mcid) in contents {
                page_contexts
                    .entry(*page)
                    .or_default()
                    .add_alt_text_candidate(*mcid, &alt_text);
            }
        }
    }

    if let Some(actual_text) = actual_text.as_ref() {
        if contents.is_empty() {
            summary.actual_text_without_mcid += 1;
            if expansion_text.is_some() {
                summary.expansion_without_mcid += 1;
            }
        } else {
            for (page, mcids) in by_page(contents) {
                let page_ctx = page_contexts.entry(page).or_default();
                for mcid in &mcids {
                    page_ctx.merge_metadata(*mcid, &metadata);
                }
                page_ctx.push_reading_item(TaggedReadingItem::ActualText {
                    text: actual_text.clone(),
                    mcids,
                    metadata: metadata.clone(),
                });
            }
        }
    }
    if actual_text.is_some() {
        // It stands for everything below.
        state.next_node = node.next;
    } else {
        for child in &elem.children {
            match child {
                StructChild::MarkedContentRef { mcid, page, .. } => {
                    let page_ctx = page_contexts.entry(*page).or_default();
                    page_ctx.merge_metadata(*mcid, &metadata);
                    page_ctx.push_reading_item(TaggedReadingItem::Mcid {
                        mcid: *mcid,
                        metadata: metadata.clone(),
                    });
                }
                StructChild::StructElem(child_elem) => {
                    traverse_structure_element(
                        child_elem,
                        outline,
                        state,
                        current_lang.clone(),
                        page_contexts,
                        summary,
                    );
                }
                StructChild::ObjectRef(..) => summary.object_ref_count += 1,
            }
        }
    }

    if can_open_section && let Some(end_hint) = section_end_hint_for(elem) {
        state.section_depth -= 1;
        push_page_scoped_reading_item(
            page_contexts,
            node.last_page,
            TaggedReadingItem::StructuralEnd { hint: end_hint },
        );
    }

    unwind_traversal_state(elem, state, unwind_state);
}

fn push_page_scoped_reading_item(
    page_contexts: &mut HashMap<u32, TaggedPageContext>,
    page: Option<u32>,
    item: TaggedReadingItem,
) {
    if let Some(page) = page {
        page_contexts
            .entry(page)
            .or_default()
            .push_reading_item(item);
    }
}

fn unwind_traversal_state(
    elem: &StructElem,
    state: &mut TraversalState,
    unwind_state: TraversalUnwindState,
) {
    if matches!(elem.struct_type, StructType::LI) {
        state.active_list_item = unwind_state.previous_list_item;
    }

    if matches!(elem.struct_type, StructType::TH | StructType::TD) {
        state.active_cell = unwind_state.previous_cell;
    }

    if matches!(elem.struct_type, StructType::TR)
        && let Some(table) = state.table_stack.last_mut()
    {
        table.current_row = unwind_state.previous_row;
    }

    if unwind_state.pushed_table {
        let _ = state.table_stack.pop();
    }

    if unwind_state.pushed_list {
        let _ = state.list_stack.pop();
    }

    if unwind_state.pushed_link {
        let _ = state.link_stack.pop();
    }

    if unwind_state.pushed_block.is_some() {
        let _ = state.block_stack.pop();
    }
}

/// What each element holds, itself and below, gathered in one pass: asking
/// again at each level would cost the square of the depth.
#[derive(Default)]
struct Outline {
    /// Elements, in the order they are traversed.
    nodes: Vec<OutlineNode>,
    /// Page and identifier of the marked contents, in reading order.
    contents: Vec<(u32, u32)>,
}

struct OutlineNode {
    contents: Range<usize>,
    /// Position after the last element below this one.
    next: usize,
    first_page: Option<u32>,
    last_page: Option<u32>,
}

impl Outline {
    fn new(roots: &[StructElem]) -> Self {
        let mut outline = Self::default();
        for root in roots {
            outline.add(root);
        }
        outline
    }

    /// Returns the first and last pages of the element.
    fn add(&mut self, elem: &StructElem) -> (Option<u32>, Option<u32>) {
        let index = self.nodes.len();
        let start = self.contents.len();
        let (mut first_page, mut last_page) = (elem.page, elem.page);
        self.nodes.push(OutlineNode {
            contents: start..start,
            next: index,
            first_page,
            last_page,
        });
        for child in &elem.children {
            let (first, last) = match child {
                StructChild::MarkedContentRef { mcid, page, .. } => {
                    self.contents.push((*page, *mcid));
                    (Some(*page), Some(*page))
                }
                StructChild::StructElem(child) => self.add(child),
                StructChild::ObjectRef(..) => continue,
            };
            first_page = first_page.into_iter().chain(first).min();
            last_page = last_page.max(last);
        }
        self.nodes[index] = OutlineNode {
            contents: start..self.contents.len(),
            next: self.nodes.len(),
            first_page,
            last_page,
        };
        (first_page, last_page)
    }
}

/// Group contents by page, each once.
fn by_page(contents: &[(u32, u32)]) -> BTreeMap<u32, Vec<u32>> {
    let mut seen = HashSet::new();
    let mut pages: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(page, mcid) in contents {
        if seen.insert((page, mcid)) {
            pages.entry(page).or_default().push(mcid);
        }
    }
    pages
}
