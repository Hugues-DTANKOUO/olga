//! Layout shared by the tree renderers (`md_tree`, `text_tree`).

use crate::model::{DocumentNode, NodeKind};

/// Widest padding applied to a column. Beyond it, aligning the other rows
/// costs more than it helps the reader.
const MAX_COLUMN_WIDTH: usize = 120;

/// Empty slots tolerated per real cell before rows are no longer aligned.
const MAX_SLOTS_PER_CELL: usize = 32;

/// The cells of a table node as rows of equal length, without the columns in
/// which no cell starts: wide merged cells would otherwise add empty ones.
///
/// Rows that hardly share any column hold only their own cells, except the
/// first which is always complete.
pub(super) fn table_rows(table: &DocumentNode) -> Vec<Vec<&str>> {
    let mut rows: Vec<Vec<(u32, &str)>> = table
        .children
        .iter()
        .filter(|row| matches!(row.kind, NodeKind::TableRow))
        .map(|row| {
            row.children
                .iter()
                .filter_map(|cell| match &cell.kind {
                    NodeKind::TableCell { col, text, .. } => Some((*col, text.as_str())),
                    _ => None,
                })
                .collect()
        })
        .collect();

    let mut columns: Vec<u32> = rows.iter().flatten().map(|(col, _)| *col).collect();
    let budget = columns.len().saturating_mul(MAX_SLOTS_PER_CELL).max(4096);
    columns.sort_unstable();
    columns.dedup();

    if rows.len().saturating_mul(columns.len()) > budget {
        let width = rows.iter().map(Vec::len).max().unwrap_or_default();
        let mut rows: Vec<Vec<&str>> = rows
            .iter_mut()
            .map(|cells| cells.drain(..).map(|(_, text)| text).collect())
            .collect();
        if let Some(first) = rows.first_mut() {
            first.resize(width, "");
        }
        return rows;
    }

    rows.into_iter()
        .map(|cells| {
            let mut row = vec![""; columns.len()];
            for (col, text) in cells {
                if let Ok(index) = columns.binary_search(&col) {
                    row[index] = text;
                }
            }
            row
        })
        .collect()
}

/// Width of each column in characters, at least 3 for the separator line.
pub(super) fn column_widths<S: AsRef<str>>(rows: &[Vec<S>]) -> Vec<usize> {
    let mut widths = vec![3; rows.first().map_or(0, Vec::len)];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width)
                .max(cell.as_ref().chars().count())
                .min(MAX_COLUMN_WIDTH);
        }
    }
    widths
}

/// The items of a list with their depth and their number: the one given by the
/// source, or their rank among their siblings.
pub(super) fn list_items(list: &DocumentNode) -> impl Iterator<Item = (usize, i32, &str)> {
    let mut ranks: Vec<i32> = Vec::new();
    list.children.iter().filter_map(move |item| {
        let NodeKind::ListItem { text } = &item.kind else {
            return None;
        };
        let depth = item_depth(item);
        ranks.resize(depth + 1, 0);
        let number = item.metadata.get("number").and_then(|n| n.parse().ok());
        ranks[depth] = number.unwrap_or(ranks[depth].saturating_add(1));
        Some((depth, ranks[depth], text.as_str()))
    })
}

fn item_depth(item: &DocumentNode) -> usize {
    item.metadata
        .get("depth")
        .and_then(|depth| depth.parse::<u8>().ok())
        .map_or(0, usize::from)
}

/// Set a list apart from what precedes it, unless it goes on with the same
/// nested list: a list node holds one kind of marker, so numbers nested in
/// bullets are a node of their own.
pub(super) fn separate_list(
    previous: Option<&DocumentNode>,
    node: &DocumentNode,
    out: &mut String,
) {
    let is_list = |node: &DocumentNode| matches!(node.kind, NodeKind::List { .. });
    let is_nested = |item: Option<&DocumentNode>| item.is_some_and(|item| item_depth(item) > 0);
    if !is_list(node) {
        return;
    }
    let continues = previous.is_some_and(|previous| {
        is_list(previous)
            && (is_nested(previous.children.last()) || is_nested(node.children.first()))
    });
    if !continues {
        ensure_blank_line(out);
    }
}

/// Code without the blank lines around it, its indentation intact.
pub(super) fn code_lines(text: &str) -> &str {
    let text = text.trim_end();
    let first_line = text.len() - text.trim_start().len();
    let start = text[..first_line].rfind('\n').map_or(0, |index| index + 1);
    &text[start..]
}

/// Write a text whose lines after the first are indented by `indent` spaces.
pub(super) fn push_hanging(out: &mut String, text: &str, indent: usize) {
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', indent));
        }
        out.push_str(line);
    }
}

pub(super) fn ensure_blank_line(out: &mut String) {
    if out.is_empty() || out.ends_with("\n\n") {
        return;
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push('\n');
}
