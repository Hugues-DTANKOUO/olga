use serde_json::{Value, json};

use crate::model::{BoundingBox, DocumentNode, NodeKind};
use crate::output::table_grid::GridAxes;

use super::helpers::{round2, round4};
use super::nodes::ElementCounter;

pub(super) struct TableContext {
    pub(super) id: String,
    pub(super) bbox: Value,
    pub(super) page: u32,
    pub(super) source_str: String,
}

pub(super) fn render_table(
    node: &DocumentNode,
    rows: u32,
    cols: u32,
    ctx: TableContext,
    counter: &mut ElementCounter,
) -> Value {
    // Collect all cells from the tree: Table → TableRow → TableCell
    let mut cell_list: Vec<CellInfo> = Vec::new();
    for row_node in &node.children {
        match &row_node.kind {
            NodeKind::TableRow => {
                for cell_node in &row_node.children {
                    if let NodeKind::TableCell {
                        row,
                        col,
                        rowspan,
                        colspan,
                        text,
                    } = &cell_node.kind
                    {
                        cell_list.push(CellInfo {
                            row: *row,
                            col: *col,
                            rowspan: *rowspan,
                            colspan: *colspan,
                            text: text.clone(),
                            bbox: cell_node.bbox,
                            is_header: *row == 0 || is_marked_header(cell_node),
                        });
                    }
                }
            }
            NodeKind::TableCell {
                row,
                col,
                rowspan,
                colspan,
                text,
            } => {
                // Direct child cells (no TableRow wrapper)
                cell_list.push(CellInfo {
                    row: *row,
                    col: *col,
                    rowspan: *rowspan,
                    colspan: *colspan,
                    text: text.clone(),
                    bbox: row_node.bbox,
                    is_header: *row == 0 || is_marked_header(row_node),
                });
            }
            _ => {}
        }
    }

    // `headers` is the first used row and `data` the rows below it. A table
    // too sparse to lay out has neither, only `cells`.
    let axes = GridAxes::fit(cell_list.iter().map(|c| (c.row, c.col)));
    let mut grid = axes.as_ref().map_or_else(Vec::new, |axes| {
        vec![vec![String::new(); axes.cols.len()]; axes.rows.len()]
    });
    if let Some(axes) = &axes {
        for cell in &cell_list {
            if let Some((r, c)) = axes.slot(cell.row, cell.col) {
                grid[r][c].clone_from(&cell.text);
            }
        }
    }
    let data = grid.split_off(grid.len().min(1));
    let headers = grid.pop().unwrap_or_default();

    // `cells` adds what the grid cannot say: spans, headers below the first
    // row, and the true position of cells when the grid skips empty ones.
    let needs_cells = !axes.is_some_and(|axes| axes.is_complete())
        || cell_list
            .iter()
            .any(|c| c.rowspan > 1 || c.colspan > 1 || (c.is_header && c.row > 0));

    let mut table_obj = json!({
        "id": ctx.id,
        "type": "table",
        "rows": rows,
        "cols": cols,
        "bbox": ctx.bbox,
        "page": ctx.page,
        "confidence": round2(node.confidence),
        "source": ctx.source_str,
        "headers": headers,
        "data": data,
    });

    if needs_cells {
        let cells_json: Vec<Value> = cell_list
            .iter()
            .map(|c| {
                let cell_id = counter.next_id(ctx.page);
                let mut cell_obj = json!({
                    "id": cell_id,
                    "row": c.row,
                    "col": c.col,
                    "text": c.text,
                    "bbox": {
                        "x": round4(c.bbox.x),
                        "y": round4(c.bbox.y),
                        "w": round4(c.bbox.width),
                        "h": round4(c.bbox.height),
                    },
                });
                if c.rowspan > 1 {
                    cell_obj["rowspan"] = json!(c.rowspan);
                }
                if c.colspan > 1 {
                    cell_obj["colspan"] = json!(c.colspan);
                }
                if c.is_header {
                    cell_obj["is_header"] = json!(true);
                }
                cell_obj
            })
            .collect();
        table_obj["cells"] = Value::Array(cells_json);
    }

    table_obj
}

fn is_marked_header(cell: &DocumentNode) -> bool {
    cell.metadata
        .get("role")
        .is_some_and(|role| role == "header")
}

struct CellInfo {
    row: u32,
    col: u32,
    rowspan: u32,
    colspan: u32,
    text: String,
    bbox: BoundingBox,
    is_header: bool,
}
