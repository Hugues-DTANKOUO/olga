use std::collections::HashMap;

use crate::error::{Warning, WarningKind};
use crate::model::{HintKind, Primitive, SemanticHint};
use crate::pipeline::PrimitiveSink;

use super::state::{
    CellFinalizeWarningScope, DocxWarningContext, FlattenedTableContext, ScopedIssueKind,
};
use super::warnings::{push_unique_warning, record_scoped_issue_summary};

/// Columns Word allows in a table. A span may exceed it only up to the number
/// of columns the table grid declares, so that a few bytes cannot claim
/// millions of cells.
const MAX_COLUMNS: u32 = 63;

/// Ancestor cells recorded on the content of a nested table.
const MAX_RECORDED_ANCESTRY: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VerticalMergeRole {
    None,
    Restart,
    Continue,
}

#[derive(Debug, Clone)]
pub(super) struct FlatteningSummary {
    pub(super) location: String,
    pub(super) page: u32,
    pub(super) nested_table_count: u32,
    pub(super) max_depth: u32,
}

#[derive(Debug, Clone)]
struct BufferedTableCell {
    row: u32,
    col: u32,
    rowspan: u32,
    colspan: u32,
    is_header: bool,
    primitive_indices: Vec<usize>,
}

/// A vertical merge that the next row may continue.
#[derive(Debug, Clone, Copy)]
struct VerticalMerge {
    origin: usize,
    last_row: u32,
    has_explicit_restart: bool,
}

/// The tables open at this point, outermost first.
///
/// Their content waits here until the outermost one ends, because a cell only
/// knows its row span once the rows below it have been read.
#[derive(Debug, Default)]
pub(super) struct TableStack {
    open: Vec<ActiveTableState>,
    pending: Vec<Primitive>,
}

impl TableStack {
    pub(super) fn last(&self) -> Option<&ActiveTableState> {
        self.open.last()
    }

    pub(super) fn last_mut(&mut self) -> Option<&mut ActiveTableState> {
        self.open.last_mut()
    }

    pub(super) fn depth(&self) -> u32 {
        self.open.len() as u32
    }

    pub(super) fn open(&mut self, table_id: u32, ancestry: Vec<FlattenedTableContext>) {
        self.open.push(ActiveTableState::new(table_id, ancestry));
    }

    /// Close the innermost table and place its content.
    pub(super) fn close(&mut self, primitives: &mut impl PrimitiveSink) {
        let Some(table) = self.open.pop() else {
            return;
        };
        for cell in &table.buffered_cells {
            for &index in &cell.primitive_indices {
                if let Some(primitive) = self.pending.get_mut(index) {
                    table.place(cell, primitive);
                }
            }
        }
        if self.open.is_empty() {
            for primitive in self.pending.drain(..) {
                primitives.emit(primitive);
            }
        }
    }

    /// Emit into the current cell, or directly when no table is open.
    pub(super) fn emit(&mut self, primitive: Primitive, primitives: &mut impl PrimitiveSink) {
        if let Some(table) = self.open.last_mut() {
            table.record_primitive(self.pending.len());
            self.pending.push(primitive);
        } else {
            primitives.emit(primitive);
        }
    }
}

#[derive(Debug)]
pub(super) struct ActiveTableState {
    pub(super) table_id: u32,
    row: u32,
    col: u32,
    /// Columns declared by `w:tblGrid`.
    grid_columns: u32,
    current_cell_colspan: u32,
    /// Whether the current row is marked as a repeating header row.
    current_row_is_header: bool,
    current_cell_vmerge: VerticalMergeRole,
    current_cell_record_idx: Option<usize>,
    in_cell: bool,
    buffered_cells: Vec<BufferedTableCell>,
    /// By first column.
    vertical_merges: HashMap<u32, VerticalMerge>,
    flattened_ancestry: Vec<FlattenedTableContext>,
}

impl ActiveTableState {
    fn new(table_id: u32, flattened_ancestry: Vec<FlattenedTableContext>) -> Self {
        Self {
            table_id,
            row: 0,
            col: 0,
            grid_columns: 0,
            current_cell_colspan: 1,
            current_row_is_header: false,
            current_cell_vmerge: VerticalMergeRole::None,
            current_cell_record_idx: None,
            in_cell: false,
            buffered_cells: Vec::new(),
            vertical_merges: HashMap::new(),
            flattened_ancestry,
        }
    }

    pub(super) fn note_grid_column(&mut self) {
        self.grid_columns += 1;
    }

    pub(super) fn start_row(&mut self) {
        self.col = 0;
        self.current_row_is_header = false;
    }

    /// Leave the first columns of the row empty (`w:gridBefore`).
    pub(super) fn skip_columns(&mut self, columns: u32) {
        self.col = self.clamp_columns(columns);
    }

    pub(super) fn start_cell(&mut self) {
        self.in_cell = true;
        self.current_cell_colspan = 1;
        self.current_cell_vmerge = VerticalMergeRole::None;
        self.current_cell_record_idx = None;
    }

    pub(super) fn note_header_row(&mut self, enabled: bool) {
        self.current_row_is_header = enabled;
    }

    pub(super) fn set_current_colspan(&mut self, colspan: u32) {
        self.current_cell_colspan = self.clamp_columns(colspan).max(1);
    }

    fn clamp_columns(&self, columns: u32) -> u32 {
        columns.min(self.grid_columns.max(MAX_COLUMNS))
    }

    pub(super) fn set_vertical_merge_role(&mut self, role: VerticalMergeRole) {
        self.current_cell_vmerge = role;
    }

    pub(super) fn finalize_current_cell_properties(
        &mut self,
        warning_ctx: &mut DocxWarningContext<'_>,
        scope: CellFinalizeWarningScope<'_>,
    ) {
        if self.current_cell_record_idx.is_some() {
            return;
        }

        match self.current_cell_vmerge {
            VerticalMergeRole::None => {}
            VerticalMergeRole::Restart => self.start_vertical_merge(true),
            VerticalMergeRole::Continue => {
                let row = self.row;
                let colspan = self.current_cell_colspan;
                let merge = self
                    .vertical_merges
                    .get_mut(&self.col)
                    .filter(|merge| merge.last_row + 1 == row);
                if merge
                    .as_ref()
                    .is_none_or(|merge| !merge.has_explicit_restart)
                {
                    push_unique_warning(
                        warning_ctx.warnings,
                        warning_ctx.warning_dedup_keys,
                        format!("vmerge_without_restart:{}", scope.summary.key),
                        Warning {
                            kind: WarningKind::PartialExtraction,
                            message: format!(
                                "DOCX {} continues a vertical merge without a matching restart cell",
                                scope.warning.location
                            ),
                            page: Some(warning_ctx.current_page),
                        },
                    );
                    record_scoped_issue_summary(
                        warning_ctx.scoped_issue_summaries,
                        scope.summary.key,
                        scope.summary.location,
                        warning_ctx.current_page,
                        ScopedIssueKind::VerticalMergeWithoutRestart,
                    );
                }
                let Some(merge) = merge else {
                    self.start_vertical_merge(false);
                    return;
                };

                merge.last_row = row;
                let origin_idx = merge.origin;
                self.current_cell_record_idx = Some(origin_idx);
                let origin = &mut self.buffered_cells[origin_idx];
                origin.rowspan = row - origin.row + 1;
                if origin.colspan != colspan {
                    push_unique_warning(
                        warning_ctx.warnings,
                        warning_ctx.warning_dedup_keys,
                        format!(
                            "vmerge_colspan_mismatch:{}:{}:{}",
                            scope.summary.key, colspan, origin.colspan
                        ),
                        Warning {
                            kind: WarningKind::PartialExtraction,
                            message: format!(
                                "DOCX {} continues a vertical merge with colspan {} but the restart cell used colspan {}",
                                scope.warning.location, colspan, origin.colspan
                            ),
                            page: Some(warning_ctx.current_page),
                        },
                    );
                    record_scoped_issue_summary(
                        warning_ctx.scoped_issue_summaries,
                        scope.summary.key,
                        scope.summary.location,
                        warning_ctx.current_page,
                        ScopedIssueKind::VerticalMergeColspanMismatch,
                    );
                }
            }
        }
    }

    fn start_vertical_merge(&mut self, has_explicit_restart: bool) {
        let origin = self.ensure_current_cell_record();
        self.vertical_merges.insert(
            self.col,
            VerticalMerge {
                origin,
                last_row: self.row,
                has_explicit_restart,
            },
        );
    }

    fn ensure_current_cell_record(&mut self) -> usize {
        if let Some(idx) = self.current_cell_record_idx {
            return idx;
        }

        let idx = self.buffered_cells.len();
        self.buffered_cells.push(BufferedTableCell {
            row: self.row,
            col: self.col,
            rowspan: 1,
            colspan: self.current_cell_colspan,
            is_header: self.current_row_is_header,
            primitive_indices: Vec::new(),
        });
        self.current_cell_record_idx = Some(idx);
        idx
    }

    fn record_primitive(&mut self, index: usize) {
        let cell = self.ensure_current_cell_record();
        self.buffered_cells[cell].primitive_indices.push(index);
    }

    pub(super) fn finish_cell(&mut self) {
        self.in_cell = false;
        self.col = self.col.saturating_add(self.current_cell_colspan);
        self.current_cell_colspan = 1;
        self.current_cell_vmerge = VerticalMergeRole::None;
        self.current_cell_record_idx = None;
    }

    pub(super) fn finish_row(&mut self) {
        self.row += 1;
    }

    /// Record on `primitive` that it is in `cell`, and where the table is.
    fn place(&self, cell: &BufferedTableCell, primitive: &mut Primitive) {
        let mut push = |kind| primitive.hints.push(SemanticHint::from_format(kind));
        for &FlattenedTableContext {
            row, col, depth, ..
        } in &self.flattened_ancestry
        {
            push(HintKind::ContainedInTableCell { row, col, depth });
            push(HintKind::FlattenedFromTableCell { row, col, depth });
        }

        let &BufferedTableCell {
            row,
            col,
            rowspan,
            colspan,
            ..
        } = cell;
        push(HintKind::ContainedInTableCell { row, col, depth: 0 });
        push(if cell.is_header {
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
        });
        push(HintKind::InTable { id: self.table_id });
    }

    /// The ancestry of a table that opens here, if this is inside a cell.
    pub(super) fn current_flattened_child_context(&self) -> Option<Vec<FlattenedTableContext>> {
        self.in_cell.then(|| {
            let mut ancestry = self.flattened_ancestry.clone();
            if ancestry.len() < MAX_RECORDED_ANCESTRY {
                ancestry.push(FlattenedTableContext {
                    table_id: self.table_id,
                    row: self.row,
                    col: self.col,
                    depth: ancestry.len() as u32 + 1,
                });
            }
            ancestry
        })
    }

    pub(super) fn current_cell(&self) -> Option<(u32, u32)> {
        self.in_cell.then_some((self.row, self.col))
    }

    pub(super) fn current_cell_warning_scope(&self) -> Option<(String, String)> {
        self.current_cell().map(|(row, col)| {
            (
                format!("table:{}:{row}:{col}", self.table_id),
                format!("table cell ({row}, {col})"),
            )
        })
    }
}
