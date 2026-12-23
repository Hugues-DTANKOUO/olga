//! Turns the cells of a sheet into primitives.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use unicode_normalization::UnicodeNormalization;

use crate::error::{Warning, WarningKind};
use crate::model::*;
use crate::pipeline::PrimitiveSink;

use super::super::types::{SheetContext, SheetNativeMetadata};
use super::raw::SheetCell;

/// Counters shared by all the sheets of a workbook.
#[derive(Default)]
pub(super) struct Ordinals {
    source_order: u64,
    tables: u32,
}

/// Emit a sheet: its name, then its tables one after the other.
pub(super) fn emit_sheet(
    page: u32,
    sheet_name: &str,
    metadata: SheetNativeMetadata,
    mut cells: Vec<SheetCell<'_>>,
    ordinals: &mut Ordinals,
    primitives: &mut impl PrimitiveSink,
    warnings: &mut Vec<Warning>,
) {
    add_commented_blanks(&metadata, &mut cells);
    if cells.is_empty() {
        return;
    }
    let total_rows = cells.iter().map(|c| c.row + 1).max().unwrap_or(1);
    let total_cols = cells.iter().map(|c| c.col + 1).max().unwrap_or(1);
    let ctx = SheetContext::new(total_rows, total_cols, metadata);
    cells.retain(|cell| !ctx.is_merged_non_origin(cell.row, cell.col));

    let inferred_header = infer_header_row(&ctx, &cells);
    if let Some(row) = inferred_header {
        warnings.push(Warning {
            kind: WarningKind::HeuristicInference,
            message: format!(
                "Sheet '{sheet_name}' has no native SpreadsheetML table metadata; treating row {} as a header via all-string fallback heuristic",
                row + 1
            ),
            page: Some(page),
        });
    }

    let mut emitter = Emitter {
        page,
        ctx: &ctx,
        ordinals,
        primitives,
    };
    emitter.title(sheet_name);
    for block in split_into_blocks(&ctx, cells) {
        emitter.block(block, inferred_header);
    }
}

/// A comment on an empty cell is content too. Such a cell may be missing from
/// the sheet altogether.
fn add_commented_blanks(metadata: &SheetNativeMetadata, cells: &mut Vec<SheetCell<'_>>) {
    if metadata.comments.is_empty() {
        return;
    }
    let filled: HashSet<_> = cells.iter().map(|c| (c.row, c.col)).collect();
    let blanks = metadata.comments.keys().filter(|key| !filled.contains(key));
    cells.extend(blanks.map(|&(row, col)| SheetCell {
        row,
        col,
        content: Cow::default(),
        is_text: true,
    }));
    cells.sort_by_key(|c| (c.row, c.col));
}

/// Without declared tables, a first row made only of text labels the columns.
fn infer_header_row(ctx: &SheetContext, cells: &[SheetCell<'_>]) -> Option<u32> {
    let has_rows_below = cells.iter().any(|c| c.row > 0);
    let mut first_row = cells.iter().filter(|c| c.row == 0).peekable();
    (ctx.native_tables.is_empty()
        && has_rows_below
        && first_row.peek().is_some()
        && first_row.all(|c| c.is_text))
    .then_some(0)
}

/// Cells that are read together.
struct Block<'a> {
    kind: BlockKind,
    cells: Vec<SheetCell<'a>>,
}

#[derive(Clone, Copy)]
enum BlockKind {
    /// A declared table, by index.
    Native(usize),
    /// A sheet that declares no table: one grid with the sheet's coordinates.
    Sheet,
    /// Cells around declared tables that form rows of their own.
    LooseGrid { first_row: u32 },
    /// Titles and notes around declared tables.
    LooseText,
}

/// Group cells by declared table, in order of appearance.
///
/// The others are grouped by their place relative to the tables (above, next
/// to, below), so that a title, the notes beside a table and its total line do
/// not end up in one grid.
fn split_into_blocks<'a>(ctx: &SheetContext, cells: Vec<SheetCell<'a>>) -> Vec<Block<'a>> {
    if ctx.native_tables.is_empty() {
        return vec![Block {
            kind: BlockKind::Sheet,
            cells,
        }];
    }

    #[derive(PartialEq, Eq, Hash)]
    enum Key {
        Native(usize),
        Loose { started: usize, ended: usize },
    }
    let mut starts: Vec<u32> = ctx.native_tables.iter().map(|t| t.start_row).collect();
    let mut ends: Vec<u32> = ctx.native_tables.iter().map(|t| t.end_row).collect();
    starts.sort_unstable();
    ends.sort_unstable();

    let mut blocks: Vec<Block<'a>> = Vec::new();
    let mut index: HashMap<Key, usize> = HashMap::new();
    for cell in cells {
        let native = ctx.native_table_at(cell.row, cell.col);
        let key = native.map_or_else(
            || Key::Loose {
                started: starts.partition_point(|&start| start <= cell.row),
                ended: ends.partition_point(|&end| end < cell.row),
            },
            Key::Native,
        );
        let slot = *index.entry(key).or_insert_with(|| {
            blocks.push(Block {
                kind: native.map_or(BlockKind::LooseText, BlockKind::Native),
                cells: Vec::new(),
            });
            blocks.len() - 1
        });
        blocks[slot].cells.push(cell);
    }

    for block in &mut blocks {
        let has_rows = block
            .cells
            .windows(2)
            .any(|pair| pair[0].row == pair[1].row);
        if matches!(block.kind, BlockKind::LooseText) && has_rows {
            block.kind = BlockKind::LooseGrid {
                first_row: block.cells[0].row,
            };
        }
    }
    blocks
}

struct Emitter<'a, S> {
    page: u32,
    ctx: &'a SheetContext,
    ordinals: &'a mut Ordinals,
    primitives: &'a mut S,
}

impl<S: PrimitiveSink> Emitter<'_, S> {
    /// Emit the sheet name as a heading: with several sheets, it is what tells
    /// a reader where one ends and what the next is about.
    fn title(&mut self, sheet_name: &str) {
        if !sheet_name.trim().is_empty() {
            self.text(
                sheet_name,
                14.0,
                true,
                BoundingBox::new(0.0, 0.0, 1.0, 0.0),
                vec![SemanticHint::from_format(HintKind::Heading { level: 1 })],
            );
        }
    }

    fn block(&mut self, block: Block<'_>, inferred_header: Option<u32>) {
        let table = self.ordinals.tables;
        if !matches!(block.kind, BlockKind::LooseText) {
            self.ordinals.tables += 1;
        }
        for cell in block.cells {
            self.cell(&cell, block.kind, table, inferred_header);
        }
    }

    fn cell(
        &mut self,
        cell: &SheetCell<'_>,
        kind: BlockKind,
        table: u32,
        inferred_header: Option<u32>,
    ) {
        let &SheetCell { row, col, .. } = cell;
        let (rowspan, colspan) = self.ctx.merge_span(row, col);
        let position = match kind {
            BlockKind::Native(index) => {
                let native = &self.ctx.native_tables[index];
                let is_header = native.is_header_cell(row, col);
                Some((row - native.start_row, col - native.start_col, is_header))
            }
            BlockKind::Sheet => Some((row, col, inferred_header == Some(row))),
            BlockKind::LooseGrid { first_row } => Some((row - first_row, col, false)),
            BlockKind::LooseText => None,
        };

        let mut hints = Vec::new();
        if let Some((row, col, is_header)) = position {
            hints.push(SemanticHint::from_format(if is_header {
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
            }));
            hints.push(SemanticHint::from_format(HintKind::InTable { id: table }));
        }
        if let Some(target) = self.ctx.hyperlink_for_cell(row, col) {
            hints.push(SemanticHint::from_format(HintKind::Link {
                url: target.to_string(),
                text: None,
            }));
        }

        let (rows, cols) = (self.ctx.total_rows as f32, self.ctx.total_cols as f32);
        let (x, y) = (col as f32 / cols, row as f32 / rows);
        let bbox = BoundingBox::new(
            x,
            y,
            (colspan as f32 / cols).min(1.0 - x),
            (rowspan as f32 / rows).min(1.0 - y),
        );
        let is_header = position.is_some_and(|(_, _, is_header)| is_header);
        let content = annotate(&cell.content, self.ctx.comment_for_cell(row, col));
        self.text(&content, 11.0, is_header, bbox, hints);
    }

    fn text(
        &mut self,
        content: &str,
        font_size: f32,
        is_bold: bool,
        bbox: BoundingBox,
        hints: Vec<SemanticHint>,
    ) {
        let mut primitive = Primitive::reconstructed(
            PrimitiveKind::Text {
                content: content.nfc().collect(),
                font_size,
                font_name: String::new(),
                is_bold,
                is_italic: false,
                color: None,
                char_positions: None,
                text_direction: TextDirection::default(),
                text_direction_origin: ValueOrigin::Synthetic,
                lang: None,
                lang_origin: None,
            },
            bbox,
            self.page,
            self.ordinals.source_order,
            GeometrySpace::LogicalGrid,
        );
        primitive.hints = hints;
        self.primitives.emit(primitive);
        self.ordinals.source_order += 1;
    }
}

/// Append a cell's comment to its text, as `value [note: comment]`.
///
/// The value stays first, where readers and extractors look for it. A thread
/// collapses to one line, because a cell is one.
fn annotate<'a>(content: &'a str, comment: Option<&str>) -> Cow<'a, str> {
    match comment {
        Some(comment) if !comment.is_empty() => {
            let comment = comment.replace('\n', " ");
            let separator = if content.is_empty() { "" } else { " " };
            Cow::Owned(format!("{content}{separator}[note: {comment}]"))
        }
        _ => Cow::Borrowed(content),
    }
}
