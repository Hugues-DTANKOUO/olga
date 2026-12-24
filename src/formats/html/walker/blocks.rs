//! Blocks of content collected by the walk, and their conversion to
//! primitives.
//!
//! Blocks are kept in document order until the walk ends: some hold a place
//! before their content is known (a list item comes before the lists nested in
//! it, a cell before the images it contains), and a `rowspan` is only final at
//! the end of its row group.

use crate::model::*;
use crate::pipeline::PrimitiveSink;

use super::super::structure::{ItemRole, TextRole};
use super::super::text::{TextLink, resolve_text_direction};
use super::super::types::HtmlRenderContext;

const Y_STEP: f32 = 0.02;

#[derive(Debug, Clone, Copy)]
pub(super) struct CellSpan {
    pub is_header: bool,
    pub row: u32,
    pub col: u32,
    pub rowspan: u32,
    pub colspan: u32,
}

#[derive(Debug)]
pub(super) enum BlockKind {
    /// A place reserved for content that turned out to be empty.
    Empty,
    /// A thematic break: vertical space, no content.
    Rule,
    Text(TextRole),
    /// A link standing on its own.
    Link,
    Item {
        role: ItemRole,
        depth: u8,
        ordered: bool,
        /// The outermost list the item belongs to.
        group: Option<u32>,
        number: Option<i32>,
    },
    Cell(CellSpan),
    Image {
        alt: Option<String>,
        /// The cell this image is the whole content of.
        cell: Option<CellSpan>,
        /// The cell this image comes with.
        within: Option<(u32, u32)>,
    },
    SectionStart {
        title: Option<String>,
    },
    SectionEnd,
}

#[derive(Debug)]
pub(super) struct Block {
    pub kind: BlockKind,
    pub text: String,
    pub links: Vec<TextLink>,
    pub context: HtmlRenderContext,
    /// The data table the block belongs to, 0 outside tables.
    pub table: u32,
}

impl Block {
    pub fn marker(kind: BlockKind) -> Self {
        Self {
            kind,
            text: String::new(),
            links: Vec::new(),
            context: HtmlRenderContext::default(),
            table: 0,
        }
    }
}

/// Emit the blocks in order, giving each its place in the synthetic flow.
pub(super) fn emit_blocks(blocks: Vec<Block>, primitives: &mut impl PrimitiveSink) {
    let mut y = 0.0;
    let mut source_order = 0;
    for block in blocks {
        let height = match block.kind {
            BlockKind::Empty => continue,
            BlockKind::Rule => {
                y += Y_STEP;
                continue;
            }
            BlockKind::SectionStart { .. } | BlockKind::SectionEnd => 0.0,
            _ => Y_STEP,
        };
        let advance = match block.kind {
            BlockKind::SectionEnd => 0.0,
            _ => Y_STEP,
        };
        primitives.emit(into_primitive(block, y, height, source_order));
        y += advance;
        source_order += 1;
    }
}

struct Style {
    font_size: f32,
    font_name: &'static str,
    is_bold: bool,
    is_italic: bool,
    x: f32,
    width: f32,
}

const BODY: Style = Style {
    font_size: 11.0,
    font_name: "",
    is_bold: false,
    is_italic: false,
    x: 0.0,
    width: 1.0,
};

/// A block indented from the left edge. Nesting deeper than the page is wide
/// stops moving right.
fn indented(x: f32) -> Style {
    let x = x.min(0.9);
    Style {
        x,
        width: 1.0 - x,
        ..BODY
    }
}

fn into_primitive(block: Block, y: f32, height: f32, source_order: u64) -> Primitive {
    let Block {
        kind,
        text,
        links,
        context,
        table,
    } = block;
    let is_cell = matches!(
        kind,
        BlockKind::Cell(_)
            | BlockKind::Image { cell: Some(_), .. }
            | BlockKind::Image {
                within: Some(_),
                ..
            }
    );

    let (style, hint) = match kind {
        BlockKind::Image { alt, cell, within } => {
            let hint = match (cell, within) {
                (Some(cell), _) => Some(cell_hint(cell)),
                (None, Some((row, col))) => {
                    Some(HintKind::ContainedInTableCell { row, col, depth: 0 })
                }
                (None, None) => None,
            };
            let mut primitive = Primitive::synthetic(
                PrimitiveKind::Image {
                    format: ImageFormat::Unknown,
                    data: Default::default(),
                    alt_text: alt,
                },
                BoundingBox::new(0.0, y, 1.0, height),
                0,
                source_order,
                GeometrySpace::DomFlow,
            );
            if let Some(hint) = hint {
                primitive = primitive.with_hint(SemanticHint::from_format(hint));
            }
            return with_context(primitive, is_cell.then_some(table), links);
        }
        BlockKind::Empty | BlockKind::Rule | BlockKind::Link => (BODY, None),
        BlockKind::Text(role) => {
            let (style, hint) = text_style(role);
            (style, Some(hint))
        }
        BlockKind::Item {
            role,
            depth,
            ordered,
            group,
            number,
        } => {
            let indent = 0.03 * f32::from(depth);
            let style = match role {
                ItemRole::ListItem => indented(indent + 0.03),
                ItemRole::Term => Style {
                    is_bold: true,
                    ..indented(indent)
                },
                ItemRole::Detail => indented(indent),
            };
            let hint = HintKind::ListItem {
                depth,
                ordered,
                list_group: group,
                number,
            };
            (style, Some(hint))
        }
        BlockKind::Cell(cell) => (
            Style {
                is_bold: cell.is_header,
                ..BODY
            },
            Some(cell_hint(cell)),
        ),
        BlockKind::SectionStart { title } => (
            Style {
                font_size: 0.0,
                ..BODY
            },
            Some(HintKind::SectionStart { title }),
        ),
        BlockKind::SectionEnd => (
            Style {
                font_size: 0.0,
                ..BODY
            },
            Some(HintKind::SectionEnd),
        ),
    };

    let (text_direction, text_direction_origin) = resolve_text_direction(&context, &text);
    let mut primitive = Primitive::synthetic(
        PrimitiveKind::Text {
            content: text,
            font_size: style.font_size,
            font_name: style.font_name.to_string(),
            is_bold: style.is_bold,
            is_italic: style.is_italic,
            color: None,
            char_positions: None,
            text_direction,
            text_direction_origin,
            lang: context.lang.as_deref().map(str::to_string),
            lang_origin: context.lang_origin,
        },
        BoundingBox::new(style.x, y, style.width, height),
        0,
        source_order,
        GeometrySpace::DomFlow,
    );
    if let Some(hint) = hint {
        primitive = primitive.with_hint(SemanticHint::from_format(hint));
    }
    with_context(primitive, is_cell.then_some(table), links)
}

fn with_context(mut primitive: Primitive, table: Option<u32>, links: Vec<TextLink>) -> Primitive {
    if let Some(id) = table {
        primitive = primitive.with_hint(SemanticHint::from_format(HintKind::InTable { id }));
    }
    for TextLink { url, text } in links {
        primitive = primitive.with_hint(SemanticHint::from_format(HintKind::Link {
            url: url.to_string(),
            text,
        }));
    }
    primitive
}

fn cell_hint(cell: CellSpan) -> HintKind {
    let CellSpan {
        is_header,
        row,
        col,
        rowspan,
        colspan,
    } = cell;
    if is_header {
        HintKind::TableHeader {
            row,
            col,
            rowspan,
            colspan,
        }
    } else {
        HintKind::TableCell {
            row,
            col,
            rowspan,
            colspan,
        }
    }
}

fn text_style(role: TextRole) -> (Style, HintKind) {
    match role {
        TextRole::Paragraph => (BODY, HintKind::Paragraph),
        TextRole::Summary => (
            Style {
                is_bold: true,
                ..BODY
            },
            HintKind::Paragraph,
        ),
        TextRole::Heading(level) => (
            Style {
                font_size: heading_font_size(level),
                is_bold: true,
                ..BODY
            },
            HintKind::Heading { level },
        ),
        TextRole::BlockQuote => (
            Style {
                is_italic: true,
                x: 0.05,
                width: 0.9,
                ..BODY
            },
            HintKind::BlockQuote,
        ),
        TextRole::CodeBlock => (
            Style {
                font_size: 10.0,
                font_name: "monospace",
                ..BODY
            },
            HintKind::CodeBlock,
        ),
        TextRole::Sidebar => (
            Style {
                x: 0.03,
                width: 0.94,
                ..BODY
            },
            HintKind::Sidebar,
        ),
    }
}

fn heading_font_size(level: u8) -> f32 {
    match level {
        1 => 24.0,
        2 => 20.0,
        3 => 16.0,
        4 => 14.0,
        5 => 12.0,
        _ => 11.0,
    }
}
