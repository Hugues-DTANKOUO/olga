//! DOM tree walker — converts HTML elements to Primitives with SemanticHints.
//!
//! One iterative traversal in document order. Every text node goes to the
//! innermost open *frame*, the block whose text is being collected; entering
//! or leaving a block ends the current line or the current block. Nothing is
//! read twice and nothing is left out because an element was not expected
//! where it stands.
//!
//! What a block element does depends on the frame around it:
//!
//! * in a container (`<body>`, `<div>`, `<section>`…) it becomes a block of
//!   its own, and loose text around it becomes paragraphs;
//! * in a text (`<p>`, `<h1>`, `<blockquote>`…), a list item or a table cell,
//!   it is a new line of that text;
//! * lists nested in a text or an item keep their items, and tables nested in
//!   anything keep their cells; only a table cell folds a nested list, since a
//!   grid cell holds one text.
//!
//! Visibility, directionality, and whitespace are respected from HTML
//! attributes and inline styles. Positions emitted by this decoder are
//! synthetic, normalized coordinates that preserve DOM order and nesting
//! hints. They are not physical layout boxes.
//!
//! Visibility is derived per the HTML/CSS specs, not per the ARIA spec —
//! see `is_hidden` in `render.rs` for the precise list of signals we respect
//! (and why `aria-hidden` is not one of them).

mod blocks;
mod tables;

use std::rc::Rc;

use ego_tree::NodeRef;
use scraper::Node;
use scraper::node::Element;

use crate::error::{Warning, WarningKind};
use crate::pipeline::PrimitiveSink;

use self::blocks::{Block, BlockKind, CellSpan, emit_blocks};
use self::tables::{TableGrid, parse_html_integer};
use super::render::{GlobalAttrs, derive_render_context};
use super::structure::{
    ElementKind, ItemRole, StructureRole, TextRole, aria_structure_role, display_structure_role,
    is_bottom_caption, is_presentational, is_skipped, native_kind,
};
use super::text::{ActiveLink, CollectedText, TextCollector, TextLink};
use super::types::{HtmlRenderContext, HtmlWhitespaceMode, Reporter};

/// Sections become nested nodes that later stages walk recursively. Deeper
/// ones keep their content but not their boundaries.
const MAX_SECTION_DEPTH: u32 = 64;

/// Walk the parsed HTML DOM and emit Primitives.
pub(crate) fn walk_dom(
    document: &scraper::Html,
    primitives: &mut impl PrimitiveSink,
    warnings: &mut Vec<Warning>,
) {
    let mut walker = Walker::new();
    let root = *document.root_element();
    let mut node = root;
    'walk: loop {
        let entered = match node.value() {
            Node::Text(text) => {
                walker.text(text);
                false
            }
            Node::Element(element) => walker.enter(element, node),
            _ => false,
        };
        if entered {
            if let Some(child) = node.first_child() {
                node = child;
                continue;
            }
            walker.leave();
        }
        loop {
            if node == root {
                break 'walk;
            }
            if let Some(sibling) = node.next_sibling() {
                node = sibling;
                break;
            }
            let Some(parent) = node.parent() else {
                break 'walk;
            };
            node = parent;
            walker.leave();
        }
    }
    walker.flush();
    emit_blocks(walker.blocks, primitives);
    warnings.append(&mut walker.report.warnings);
}

/// The block whose text is being collected.
struct Frame {
    kind: FrameKind,
    context: HtmlRenderContext,
    text: TextCollector,
    /// Images met inside the text, emitted after it.
    images: Vec<Block>,
}

enum FrameKind {
    /// Holds blocks; loose text between them becomes blocks of `role`.
    Container {
        role: TextRole,
        /// Set when that role is a guess from a meaningless tag.
        guessed_from: Option<&'static str>,
    },
    /// One text, cut only by the lists and tables inside it.
    Text(TextRole),
    /// A list item: its text is gathered at `block`, before what it nests.
    Item {
        block: usize,
    },
    /// A table cell: everything but nested tables is its text.
    Cell {
        block: usize,
        span: CellSpan,
    },
    Caption {
        is_bottom: bool,
    },
}

/// An element being walked, and what to undo when leaving it.
struct Open {
    context: HtmlRenderContext,
    has_link: bool,
    exit: Exit,
}

enum Exit {
    Nothing,
    LineBreak,
    WordBreak,
    Frame,
    Section,
    List,
    Table,
    LayoutTable,
    RowGroup { outer_is_header: bool },
    Row,
    Cell,
}

struct ListLevel {
    depth: u8,
    ordered: bool,
    /// Terms and their details take two levels.
    is_definition: bool,
    /// The outermost list this one is nested in, or itself.
    group: u32,
    next_number: i32,
    step: i32,
}

#[derive(Default)]
struct OpenTable {
    /// Identifies the innermost data table, 0 when there is none.
    id: u32,
    is_layout: bool,
    has_open_cell: bool,
    /// Position of its first block.
    start: usize,
    grid: TableGrid,
    /// Captions to place under the table.
    bottom_captions: Vec<Block>,
}

struct Walker {
    opens: Vec<Open>,
    frames: Vec<Frame>,
    lists: Vec<ListLevel>,
    tables: Vec<OpenTable>,
    links: Vec<ActiveLink>,
    blocks: Vec<Block>,
    /// Images found in list items, placed after the list so as not to cut it.
    list_images: Vec<Block>,
    next_link: u32,
    next_table: u32,
    next_list: u32,
    section_depth: u32,
    report: Reporter,
}

impl Walker {
    fn new() -> Self {
        let context = HtmlRenderContext::default();
        Self {
            opens: Vec::new(),
            frames: vec![Frame {
                kind: FrameKind::Container {
                    role: TextRole::Paragraph,
                    guessed_from: None,
                },
                context,
                text: TextCollector::default(),
                images: Vec::new(),
            }],
            lists: Vec::new(),
            tables: Vec::new(),
            links: Vec::new(),
            blocks: Vec::new(),
            list_images: Vec::new(),
            next_link: 0,
            next_table: 1,
            next_list: 0,
            section_depth: 0,
            report: Reporter::default(),
        }
    }

    // -- Traversal events ---------------------------------------------------

    fn text(&mut self, text: &str) {
        let mode = self.whitespace_mode();
        self.push_text(text, mode);
    }

    /// Enter an element. Returns whether its children are to be walked, in
    /// which case `leave` must follow them.
    fn enter(&mut self, element: &Element, node: NodeRef<Node>) -> bool {
        let tag = element.name();
        if is_skipped(tag) {
            return false;
        }
        let attrs = GlobalAttrs::of(element);
        let context = {
            let root = HtmlRenderContext::default();
            let parent = self.opens.last().map_or(&root, |open| &open.context);
            match derive_render_context(tag, &attrs, parent, &mut self.report) {
                Some(context) => context,
                None => return false,
            }
        };

        let link = match tag {
            "a" | "area" => element.attr("href").filter(|href| !href.is_empty()),
            _ => None,
        };
        if let Some(href) = link {
            self.links.push(ActiveLink {
                serial: self.next_link,
                url: Rc::from(href),
            });
            self.next_link += 1;
        }

        let exit = self.open(tag, element, node, &attrs, &context);
        match exit {
            Some(exit) => {
                self.opens.push(Open {
                    context,
                    has_link: link.is_some(),
                    exit,
                });
                true
            }
            None => {
                if link.is_some() {
                    self.links.pop();
                }
                false
            }
        }
    }

    /// Do what entering an element implies. `None` when the element was dealt
    /// with whole, children included.
    fn open(
        &mut self,
        tag: &str,
        element: &Element,
        node: NodeRef<Node>,
        attrs: &GlobalAttrs,
        context: &HtmlRenderContext,
    ) -> Option<Exit> {
        Some(match self.kind_of(tag, element, attrs) {
            ElementKind::Inline => Exit::Nothing,
            ElementKind::LineBreak => {
                self.frame().text.line_break(context.whitespace_mode);
                return None;
            }
            ElementKind::Rule => {
                if self.in_container() {
                    self.flush();
                    self.push_block(Block::marker(BlockKind::Rule));
                } else {
                    self.frame().text.block_break();
                }
                return None;
            }
            ElementKind::Image => {
                self.image(element.attr("alt"), context);
                return None;
            }
            ElementKind::Input => {
                self.control_text(input_text(element), context);
                return None;
            }
            ElementKind::TextArea => {
                let mut content = String::new();
                for child in node.children() {
                    if let Node::Text(text) = child.value() {
                        content.push_str(text);
                    }
                }
                let text = match content.trim() {
                    "" => element.attr("placeholder"),
                    content => Some(content),
                };
                self.control_text(text, context);
                return None;
            }
            ElementKind::Container(role) => {
                let guessed_from = match role {
                    TextRole::Paragraph => meaningless_container(tag),
                    _ => None,
                };
                self.open_block(FrameKind::Container { role, guessed_from }, context)
            }
            ElementKind::Section => self.open_section(element.attr("aria-label"), context),
            ElementKind::Text(role) => self.open_block(FrameKind::Text(role), context),
            ElementKind::Control if self.in_container() => {
                self.open_block(FrameKind::Text(TextRole::Paragraph), context)
            }
            ElementKind::Control => {
                self.frame().text.word_break();
                Exit::WordBreak
            }
            ElementKind::DefinitionList => self.open_list(false, true, (1, 1)),
            ElementKind::Item(role) => self.open_item(role, element.attr("value"), context),
            ElementKind::OptionGroup => self.open_option_group(element.attr("label"), context),
            ElementKind::LayoutTable => {
                self.interrupt();
                self.push_table(self.data_table(), true);
                Exit::LayoutTable
            }
            ElementKind::Structure(role) => {
                self.open_structure(role, element, node, attrs, context)
            }
        })
    }

    fn open_structure(
        &mut self,
        role: StructureRole,
        element: &Element,
        node: NodeRef<Node>,
        attrs: &GlobalAttrs,
        context: &HtmlRenderContext,
    ) -> Exit {
        match role {
            StructureRole::List { ordered } => {
                let ordered = ordered || context.list_ordered_hint.unwrap_or(false);
                let numbering = if element.name() == "ol" {
                    list_numbering(element, node)
                } else {
                    (1, 1)
                };
                self.open_list(ordered, false, numbering)
            }
            StructureRole::ListItem => {
                self.open_item(ItemRole::ListItem, element.attr("value"), context)
            }
            StructureRole::Table => {
                self.interrupt();
                self.push_table(self.next_table, false);
                self.next_table += 1;
                Exit::Table
            }
            StructureRole::RowGroup { is_header } => {
                let outer_is_header = match self.tables.last_mut() {
                    Some(table) => table.grid.start_group(is_header, &mut self.blocks),
                    None => false,
                };
                Exit::RowGroup { outer_is_header }
            }
            StructureRole::Row => {
                if let Some(table) = self.tables.last_mut() {
                    table.grid.start_row();
                }
                Exit::Row
            }
            StructureRole::Cell { is_header } => self.open_cell(is_header, element, context),
            StructureRole::TableCaption => {
                let is_bottom = is_bottom_caption(attrs.style, &mut self.report);
                self.interrupt();
                self.push_frame(FrameKind::Caption { is_bottom }, context);
                Exit::Frame
            }
        }
    }

    fn leave(&mut self) {
        let Some(open) = self.opens.pop() else {
            return;
        };
        match open.exit {
            Exit::Nothing => {}
            Exit::LineBreak => self.frame().text.block_break(),
            Exit::WordBreak => self.frame().text.word_break(),
            Exit::Frame => self.close_frame(),
            Exit::Section => {
                self.close_frame();
                self.section_depth -= 1;
                self.push_block(Block::marker(BlockKind::SectionEnd));
            }
            Exit::List => {
                self.interrupt();
                self.lists.pop();
                self.release_list_images();
            }
            Exit::LayoutTable => {
                self.interrupt();
                self.tables.pop();
            }
            Exit::Table => self.close_table(),
            Exit::RowGroup { outer_is_header } => {
                if let Some(table) = self.tables.last_mut() {
                    table.grid.end_group(outer_is_header, &mut self.blocks);
                }
            }
            Exit::Row => {
                if let Some(table) = self.tables.last_mut() {
                    table.grid.end_row();
                }
            }
            Exit::Cell => {
                self.close_frame();
                if let Some(table) = self.tables.last_mut() {
                    table.has_open_cell = false;
                }
            }
        }
        if open.has_link {
            self.links.pop();
        }
    }

    // -- Classification in context -------------------------------------------

    fn kind_of(&mut self, tag: &str, element: &Element, attrs: &GlobalAttrs) -> ElementKind {
        if tag == "table" && is_presentational(attrs.role) {
            return ElementKind::LayoutTable;
        }
        if let Some(role) = aria_structure_role(tag, attrs.role)
            && self.is_in_place(role)
        {
            return ElementKind::Structure(role);
        }
        if let Some((role, display)) = display_structure_role(tag, attrs.style)
            && self.is_in_place(role)
        {
            self.report.once(
                WarningKind::HeuristicInference,
                format!("css-structure:{tag}:{display}"),
                || format!(
                    "HTML structure for <{tag}> was inferred from CSS display:{display} rather than native semantic markup or ARIA roles"
                ),
            );
            return ElementKind::Structure(role);
        }
        match native_kind(tag, attrs, element.attr("aria-level")) {
            ElementKind::Structure(role) if !self.is_in_place(role) => {
                ElementKind::Container(TextRole::Paragraph)
            }
            native => native,
        }
    }

    /// Table parts mean something directly in their table only.
    fn is_in_place(&self, role: StructureRole) -> bool {
        match role {
            StructureRole::List { .. } | StructureRole::ListItem | StructureRole::Table => true,
            StructureRole::RowGroup { .. }
            | StructureRole::Row
            | StructureRole::Cell { .. }
            | StructureRole::TableCaption => self
                .tables
                .last()
                .is_some_and(|table| !table.is_layout && !table.has_open_cell),
        }
    }

    // -- Opening and closing blocks -----------------------------------------

    fn open_block(&mut self, kind: FrameKind, context: &HtmlRenderContext) -> Exit {
        if self.in_container() {
            self.flush();
            self.push_frame(kind, context);
            Exit::Frame
        } else {
            self.frame().text.block_break();
            Exit::LineBreak
        }
    }

    fn open_section(&mut self, title: Option<&str>, context: &HtmlRenderContext) -> Exit {
        let container = FrameKind::Container {
            role: TextRole::Paragraph,
            guessed_from: None,
        };
        if self.in_container() && self.section_depth >= MAX_SECTION_DEPTH {
            self.report.once(
                WarningKind::UnsupportedElement,
                "section-depth".to_string(),
                || {
                    format!(
                        "HTML sections nested deeper than {MAX_SECTION_DEPTH} levels were flattened; their content is kept"
                    )
                },
            );
            return self.open_block(container, context);
        }
        let exit = self.open_block(container, context);
        if !matches!(exit, Exit::Frame) {
            return exit;
        }
        self.section_depth += 1;
        self.push_block(Block::marker(BlockKind::SectionStart {
            title: title.map(str::to_string),
        }));
        Exit::Section
    }

    /// `numbering` is the number of the first item and the step to the next.
    fn open_list(&mut self, ordered: bool, is_definition: bool, numbering: (i32, i32)) -> Exit {
        self.interrupt();
        let group = self.lists.first().map_or(self.next_list, |list| list.group);
        self.next_list += 1;
        self.lists.push(ListLevel {
            depth: self.nested_depth(),
            ordered,
            is_definition,
            group,
            next_number: numbering.0,
            step: numbering.1,
        });
        Exit::List
    }

    fn open_item(
        &mut self,
        role: ItemRole,
        value: Option<&str>,
        context: &HtmlRenderContext,
    ) -> Exit {
        self.interrupt();
        if self.folds_lists() {
            return Exit::LineBreak;
        }
        let nested_depth = self.nested_depth();
        let group = self.lists.first().map(|list| list.group);
        let (list_depth, ordered, number) = match self.lists.last_mut() {
            Some(list) if list.is_definition == (role != ItemRole::ListItem) => {
                let value = value.filter(|_| list.ordered);
                let number = value
                    .and_then(parse_html_integer)
                    .unwrap_or(list.next_number);
                list.next_number = number.saturating_add(list.step);
                (list.depth, list.ordered, list.ordered.then_some(number))
            }
            _ => (
                nested_depth,
                context.list_ordered_hint.unwrap_or(false),
                None,
            ),
        };
        let block = self.blocks.len();
        self.push_block(Block {
            context: context.clone(),
            ..Block::marker(BlockKind::Item {
                role,
                depth: match role {
                    ItemRole::Detail => list_depth.saturating_add(1),
                    ItemRole::ListItem | ItemRole::Term => list_depth,
                },
                ordered,
                group,
                number,
            })
        });
        self.push_frame(FrameKind::Item { block }, context);
        Exit::Frame
    }

    /// `<optgroup>`: its label is an item, its options are nested in it.
    fn open_option_group(&mut self, label: Option<&str>, context: &HtmlRenderContext) -> Exit {
        let Some(label) = label.filter(|label| !label.trim().is_empty()) else {
            return Exit::Nothing;
        };
        let exit = self.open_item(ItemRole::ListItem, None, context);
        self.push_text(label, HtmlWhitespaceMode::Collapse);
        if !matches!(exit, Exit::Frame) {
            self.interrupt();
            return exit;
        }
        self.close_frame();
        self.open_list(false, false, (1, 1))
    }

    fn open_cell(
        &mut self,
        is_header: bool,
        element: &Element,
        context: &HtmlRenderContext,
    ) -> Exit {
        self.interrupt();
        let block = self.blocks.len();
        let Some(table) = self.tables.last_mut() else {
            return Exit::Nothing;
        };
        table.has_open_cell = true;
        let span = table.grid.place_cell(
            is_header,
            element.attr("rowspan"),
            element.attr("colspan"),
            block,
            &mut self.report,
        );
        self.push_block(Block {
            context: context.clone(),
            ..Block::marker(BlockKind::Cell(span))
        });
        self.push_frame(FrameKind::Cell { block, span }, context);
        Exit::Cell
    }

    fn push_table(&mut self, id: u32, is_layout: bool) {
        self.tables.push(OpenTable {
            id,
            is_layout,
            has_open_cell: false,
            start: self.blocks.len(),
            grid: TableGrid::default(),
            bottom_captions: Vec::new(),
        });
    }

    fn close_table(&mut self) {
        self.interrupt();
        let Some(mut table) = self.tables.last_mut().map(std::mem::take) else {
            return;
        };
        table.grid.end_spans(&mut self.blocks);
        for mut caption in table.bottom_captions {
            caption.table = table.id;
            self.blocks.push(caption);
        }
        self.tables.pop();

        let is_outermost = self.data_table() == 0;
        let has_nested = self.next_table > table.id + 1;
        if is_outermost && has_nested {
            // Each nested table after the one it sits in, never amid its rows.
            self.blocks[table.start..].sort_by_key(|block| block.table);
        }
    }

    fn close_frame(&mut self) {
        self.flush();
        let Some(mut frame) = self.frames.pop() else {
            return;
        };
        let content = frame.text.take();
        match frame.kind {
            FrameKind::Container { .. } | FrameKind::Text(_) => {}
            FrameKind::Item { block } => {
                self.fill(block, content);
                if self.lists.is_empty() {
                    self.release_list_images();
                }
            }
            FrameKind::Cell { block, span } => {
                let mut images = frame.images.into_iter();
                if content.is_none()
                    && let Some(mut image) = images.next()
                {
                    if let BlockKind::Image { cell, .. } = &mut image.kind {
                        *cell = Some(span);
                    }
                    image.table = self.data_table();
                    self.blocks[block] = image;
                } else {
                    self.fill(block, content);
                }
                for mut image in images {
                    if let BlockKind::Image { within, .. } = &mut image.kind {
                        *within = Some((span.row, span.col));
                    }
                    self.push_block(image);
                }
            }
            FrameKind::Caption { is_bottom } => {
                if let Some(content) = content {
                    let (text, links) = content.into_text();
                    let caption = Block {
                        text,
                        links,
                        context: frame.context,
                        ..Block::marker(BlockKind::Text(TextRole::Paragraph))
                    };
                    match self.tables.last_mut() {
                        Some(table) if is_bottom => table.bottom_captions.push(caption),
                        _ => self.push_block(caption),
                    }
                }
                for image in frame.images {
                    self.push_block(image);
                }
            }
        }
    }

    /// Give a reserved block its content, or drop it when there is none.
    fn fill(&mut self, block: usize, content: Option<CollectedText>) {
        let block = &mut self.blocks[block];
        match content {
            Some(content) => (block.text, block.links) = content.into_text(),
            None => block.kind = BlockKind::Empty,
        }
    }

    // -- Content --------------------------------------------------------------

    /// End the text being collected before a list, an item, a table or a cell.
    fn interrupt(&mut self) {
        match self.frame().kind {
            FrameKind::Container { .. } | FrameKind::Text(_) => self.flush(),
            FrameKind::Item { .. } | FrameKind::Cell { .. } | FrameKind::Caption { .. } => {
                self.frame().text.block_break();
            }
        }
    }

    /// Emit the text collected so far by a container or a text.
    fn flush(&mut self) {
        let frame = self.frame();
        let (role, guessed_from, is_container) = match frame.kind {
            FrameKind::Container { role, guessed_from } => (role, guessed_from, true),
            FrameKind::Text(role) => (role, None, false),
            _ => return,
        };
        let content = frame.text.take();
        let images = std::mem::take(&mut frame.images);
        if let Some(content) = content {
            let context = frame.context.clone();
            if is_container && content.is_only_links {
                for (text, url) in content.into_links() {
                    self.push_block(Block {
                        text,
                        links: vec![TextLink { url, text: None }],
                        context: context.clone(),
                        ..Block::marker(BlockKind::Link)
                    });
                }
            } else {
                if let Some(tag) = guessed_from {
                    self.report.once(
                        WarningKind::HeuristicInference,
                        format!("generic-container:{tag}"),
                        || format!(
                            "HTML <{tag}> was emitted as a paragraph via generic container fallback; text semantics were inferred from container content rather than native semantic markup"
                        ),
                    );
                }
                let (text, links) = content.into_text();
                self.push_block(Block {
                    text,
                    links,
                    context,
                    ..Block::marker(BlockKind::Text(role))
                });
            }
        }
        for image in images {
            self.push_block(image);
        }
    }

    fn image(&mut self, alt: Option<&str>, context: &HtmlRenderContext) {
        let image = Block {
            links: self
                .links
                .last()
                .map(|link| TextLink {
                    url: link.url.clone(),
                    text: None,
                })
                .into_iter()
                .collect(),
            context: context.clone(),
            ..Block::marker(BlockKind::Image {
                alt: alt.map(str::to_string),
                cell: None,
                within: None,
            })
        };
        let frame = self.frame();
        match frame.kind {
            FrameKind::Container { .. } | FrameKind::Text(_) if frame.text.is_blank() => {
                self.push_block(image);
            }
            FrameKind::Item { .. } => self.list_images.push(image),
            _ => frame.images.push(image),
        }
    }

    fn release_list_images(&mut self) {
        if self.lists.is_empty() {
            for image in std::mem::take(&mut self.list_images) {
                self.push_block(image);
            }
        }
    }

    /// Text shown by a form control that has no child text to walk.
    fn control_text(&mut self, text: Option<&str>, context: &HtmlRenderContext) {
        let Some(text) = text else {
            return;
        };
        if self.in_container() {
            self.open_block(FrameKind::Text(TextRole::Paragraph), context);
            self.push_text(text, HtmlWhitespaceMode::PreserveLineBreaks);
            self.close_frame();
        } else {
            self.frame().text.word_break();
            self.push_text(text, HtmlWhitespaceMode::PreserveLineBreaks);
            self.frame().text.word_break();
        }
    }

    fn push_text(&mut self, text: &str, mode: HtmlWhitespaceMode) {
        let last = self.frames.len() - 1;
        self.frames[last].text.push(text, mode, self.links.last());
    }

    fn push_block(&mut self, mut block: Block) {
        block.table = self.data_table();
        self.blocks.push(block);
    }

    fn push_frame(&mut self, kind: FrameKind, context: &HtmlRenderContext) {
        self.frames.push(Frame {
            kind,
            context: context.clone(),
            text: TextCollector::default(),
            images: Vec::new(),
        });
    }

    // -- State ------------------------------------------------------------------

    /// The innermost frame. The root frame is never closed.
    fn frame(&mut self) -> &mut Frame {
        let last = self.frames.len() - 1;
        &mut self.frames[last]
    }

    fn in_container(&mut self) -> bool {
        matches!(self.frame().kind, FrameKind::Container { .. })
    }

    /// Whether list items are lines of the current text.
    fn folds_lists(&mut self) -> bool {
        matches!(
            self.frame().kind,
            FrameKind::Cell { .. } | FrameKind::Caption { .. }
        )
    }

    fn whitespace_mode(&self) -> HtmlWhitespaceMode {
        self.opens
            .last()
            .map_or_else(Default::default, |open| open.context.whitespace_mode)
    }

    fn data_table(&self) -> u32 {
        self.tables.last().map_or(0, |table| table.id)
    }

    /// Depth of the items of a list opened here.
    fn nested_depth(&self) -> u8 {
        self.lists.last().map_or(0, |list| {
            list.depth
                .saturating_add(if list.is_definition { 2 } else { 1 })
        })
    }
}

/// Containers whose tag says nothing about the text put directly in them.
fn meaningless_container(tag: &str) -> Option<&'static str> {
    ["div", "main", "header", "footer", "nav", "form"]
        .into_iter()
        .find(|&name| name == tag)
}

/// The number of the first item of an `<ol>`, and the step to the next one.
fn list_numbering(element: &Element, node: NodeRef<Node>) -> (i32, i32) {
    let start = element.attr("start").and_then(parse_html_integer);
    if element.attr("reversed").is_none() {
        return (start.unwrap_or(1), 1);
    }
    let count_items = || {
        let items = node
            .children()
            .filter(|child| child.value().as_element().is_some_and(|e| e.name() == "li"));
        i32::try_from(items.count()).unwrap_or(i32::MAX)
    };
    (start.unwrap_or_else(count_items), -1)
}

/// The text an `<input>` shows: its value, or the hint shown in its place.
fn input_text(element: &Element) -> Option<&str> {
    let shown = |name| element.attr(name).filter(|text| !text.trim().is_empty());
    let input_type = element.attr("type").unwrap_or("text").to_ascii_lowercase();
    match input_type.as_str() {
        "hidden" | "checkbox" | "radio" | "file" | "color" | "range" => None,
        "submit" | "reset" | "button" => shown("value"),
        "image" => shown("alt"),
        "password" => shown("placeholder"),
        _ => shown("value").or_else(|| shown("placeholder")),
    }
}
