use crate::output::table_grid::GridAxes;

use super::blocks::Block;

/// Widest padding applied to a column. Beyond it, aligning the other rows
/// costs more than it helps the reader.
const MAX_COLUMN_WIDTH: usize = 120;

/// Render the cells of one table.
pub(super) fn render_table(cells: &[&Block], out: &mut String, markdown: bool) {
    let style = if markdown {
        TableStyle {
            row_start: "| ",
            row_end: " |",
            rule_separator: " | ",
            paragraph_break: "<br>",
        }
    } else {
        TableStyle {
            row_start: "",
            row_end: "",
            rule_separator: "-+-",
            paragraph_break: " ",
        }
    };
    let positions = || {
        cells
            .iter()
            .filter_map(|b| Some((b.cell?.row, b.cell?.col)))
    };
    let Some(axes) = GridAxes::fit(positions()) else {
        return render_scattered(cells, &style, out, markdown);
    };

    let mut grid = vec![vec![String::new(); axes.cols.len()]; axes.rows.len()];
    for block in cells {
        if let Some(cell) = block.cell
            && let Some((row, col)) = axes.slot(cell.row, cell.col)
        {
            let slot = &mut grid[row][col];
            if !slot.is_empty() {
                slot.push_str(style.paragraph_break);
            }
            slot.push_str(&style.cell_text(block, markdown));
        }
    }

    let mut widths = vec![3usize; axes.cols.len()];
    for row in &grid {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count()).min(MAX_COLUMN_WIDTH);
        }
    }

    for (i, row) in grid.iter().enumerate() {
        out.push_str(style.row_start);
        for (j, (cell, &width)) in row.iter().zip(&widths).enumerate() {
            if j > 0 {
                out.push_str(" | ");
            }
            out.push_str(cell);
            out.extend(std::iter::repeat_n(
                ' ',
                width.saturating_sub(cell.chars().count()),
            ));
        }
        out.push_str(style.row_end);
        out.push('\n');

        if i == 0 {
            out.push_str(style.row_start);
            for (j, &width) in widths.iter().enumerate() {
                if j > 0 {
                    out.push_str(style.rule_separator);
                }
                out.extend(std::iter::repeat_n('-', width));
            }
            out.push_str(style.row_end);
            out.push('\n');
        }
    }
}

/// One line per row, holding only the cells that exist.
fn render_scattered(cells: &[&Block], style: &TableStyle, out: &mut String, markdown: bool) {
    let mut sorted: Vec<_> = cells
        .iter()
        .filter_map(|b| Some((b.cell?.row, b.cell?.col, *b)))
        .collect();
    sorted.sort_by_key(|&(row, col, _)| (row, col));
    for row in sorted.chunk_by(|a, b| a.0 == b.0) {
        let line: Vec<String> = row
            .iter()
            .map(|(_, _, block)| style.cell_text(block, markdown))
            .collect();
        out.push_str(&line.join(" | "));
        out.push_str(if markdown { "  \n" } else { "\n" });
    }
}

struct TableStyle {
    row_start: &'static str,
    row_end: &'static str,
    rule_separator: &'static str,
    paragraph_break: &'static str,
}

impl TableStyle {
    /// A row is one line of output, so nothing in a cell may end it.
    fn cell_text(&self, block: &Block, markdown: bool) -> String {
        let text = if markdown {
            super::render::format_inline_markdown(block).replace('|', "\\|")
        } else {
            block.text.clone()
        };
        if text.contains(['\n', '\r']) {
            text.lines().collect::<Vec<_>>().join(self.paragraph_break)
        } else {
            text
        }
    }
}
