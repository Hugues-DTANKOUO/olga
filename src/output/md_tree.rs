//! Structure-based Markdown renderer.
//!
//! Converts a [`StructureResult`] into Markdown by walking the `DocumentNode`
//! tree.  Used for non-PDF formats (DOCX, HTML, XLSX) where the spatial
//! Markdown renderer (`markdown.rs`) cannot operate.
//!
//! Produces standard CommonMark with GFM table extensions.

use std::borrow::Cow;
use std::fmt::Write;

use crate::model::{DocumentNode, NodeKind};
use crate::structure::StructureResult;

use super::tree_layout::{
    code_lines, column_widths, ensure_blank_line, list_items, push_hanging, separate_list,
    table_rows,
};

/// Render a [`StructureResult`] as Markdown.
pub fn render(result: &StructureResult) -> String {
    let mut out = String::new();
    let mut current_page: u32 = 0;
    let mut previous: Option<&DocumentNode> = None;
    for child in &result.root.children {
        let node_page = child.source_pages.start;
        if node_page > current_page {
            // Insert page separator(s).
            for p in current_page..node_page {
                ensure_blank_line(&mut out);
                out.push_str(&format!("---\n_page {}_\n", p + 2));
            }
            out.push('\n');
            current_page = node_page;
        }
        separate_list(previous, child, &mut out);
        render_node(child, &mut out);
        previous = Some(child);
        // Track the end of the node's page range.
        if child.source_pages.end > current_page + 1 {
            current_page = child.source_pages.end - 1;
        }
    }
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        String::new()
    } else {
        let mut s = trimmed.to_string();
        s.push('\n');
        s
    }
}

fn render_node(node: &DocumentNode, out: &mut String) {
    match &node.kind {
        NodeKind::Document | NodeKind::Section { .. } => {
            let mut previous: Option<&DocumentNode> = None;
            for child in &node.children {
                separate_list(previous, child, out);
                render_node(child, out);
                previous = Some(child);
            }
        }

        NodeKind::Heading { level, text } => {
            ensure_blank_line(out);
            let hashes = "#".repeat((*level).min(6) as usize);
            out.push_str(&hashes);
            out.push(' ');
            let line: Vec<&str> = text.split_whitespace().collect();
            out.push_str(&line.join(" "));
            out.push('\n');
            ensure_blank_line(out);
        }

        NodeKind::Paragraph { text } => {
            ensure_blank_line(out);
            out.push_str(&escape_blocks(text.trim()));
            out.push('\n');
        }

        NodeKind::List { ordered } => {
            for (depth, number, text) in list_items(node) {
                // Four columns nest under both `- ` and `10. `.
                let indent = depth * 4;
                let marker = if *ordered {
                    format!("{number}. ")
                } else {
                    "- ".to_string()
                };
                out.extend(std::iter::repeat_n(' ', indent));
                out.push_str(&marker);
                push_hanging(out, &escape_blocks(text.trim()), indent + marker.len());
                out.push('\n');
            }
        }

        NodeKind::ListItem { text } => {
            out.push_str("- ");
            push_hanging(out, &escape_blocks(text.trim()), 2);
            out.push('\n');
        }

        NodeKind::Table { .. } => {
            ensure_blank_line(out);
            render_table(node, out);
            out.push('\n');
        }

        NodeKind::TableRow | NodeKind::TableCell { .. } => {}

        NodeKind::CodeBlock { language, text } => {
            ensure_blank_line(out);
            let fence = code_fence(text);
            out.push_str(&fence);
            if let Some(lang) = language {
                out.push_str(lang);
            }
            out.push('\n');
            out.push_str(code_lines(text));
            out.push('\n');
            out.push_str(&fence);
            out.push('\n');
        }

        NodeKind::BlockQuote { text } => {
            ensure_blank_line(out);
            for line in escape_blocks(text).lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
        }

        NodeKind::PageHeader { .. } | NodeKind::PageFooter { .. } => {
            // Skip in markdown — repeated noise.
        }

        NodeKind::Footnote { id, text } => {
            out.push_str("[^");
            out.push_str(id);
            out.push_str("]: ");
            out.push_str(text.trim());
            out.push('\n');
        }

        NodeKind::Image { alt_text, .. } => {
            let alt = alt_text.as_deref().unwrap_or("image");
            // An empty description marks an image as decoration.
            if !alt.is_empty() {
                out.push_str("![");
                out.push_str(alt);
                out.push_str("]()\n");
            }
        }

        NodeKind::AlignedLine { spans } => {
            let mut line = String::new();
            let mut cursor: usize = 0;
            for span in spans {
                if span.col_start > cursor {
                    for _ in 0..(span.col_start - cursor) {
                        line.push(' ');
                    }
                }
                // Apply formatting.
                let text = &span.text;
                let formatted = match (span.is_bold, span.is_italic, &span.link_url) {
                    (_, _, Some(url)) => format!("[{}]({})", text, url),
                    (true, true, None) => format!("***{}***", text),
                    (true, false, None) => format!("**{}**", text),
                    (false, true, None) => format!("*{}*", text),
                    (false, false, None) => text.clone(),
                };
                line.push_str(&formatted);
                cursor = span.col_start + span.text.chars().count();
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
}

/// Render a table as a GFM-style Markdown table.
fn render_table(table: &DocumentNode, out: &mut String) {
    let rows: Vec<Vec<String>> = table_rows(table)
        .into_iter()
        .map(|row| row.into_iter().map(escape_cell).collect())
        .collect();
    let widths = column_widths(&rows);

    for (index, row) in rows.iter().enumerate() {
        for (cell, width) in row.iter().zip(&widths) {
            // Writing to a String cannot fail.
            let _ = write!(out, "| {cell:<width$} ");
        }
        out.push_str("|\n");
        if index == 0 {
            for width in &widths {
                let _ = write!(out, "| {:-<width$} ", "");
            }
            out.push_str("|\n");
        }
    }
}

/// A GFM cell is one line in which `|` ends the cell.
fn escape_cell(text: &str) -> String {
    text.trim().replace('|', "\\|").replace('\n', "<br>")
}

/// Escape the lines that Markdown would read as headings, quotes, fences or
/// rules although the document has plain text there.
fn escape_blocks(text: &str) -> Cow<'_, str> {
    if !text.lines().any(is_block_syntax) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len() + 2);
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            escaped.push('\n');
        }
        if is_block_syntax(line) {
            let content = line.trim_start();
            escaped.push_str(&line[..line.len() - content.len()]);
            escaped.push('\\');
            escaped.push_str(content);
        } else {
            escaped.push_str(line);
        }
    }
    Cow::Owned(escaped)
}

fn is_block_syntax(line: &str) -> bool {
    let line = line.trim();
    let after_hashes = line.trim_start_matches('#');
    let hashes = line.len() - after_hashes.len();
    let is_heading =
        (1..=6).contains(&hashes) && (after_hashes.is_empty() || after_hashes.starts_with(' '));
    let is_rule = ['-', '=', '*', '_']
        .iter()
        .any(|&mark| line.len() >= 3 && line.chars().all(|c| c == mark));
    is_heading
        || is_rule
        || line.starts_with('>')
        || line.starts_with("```")
        || line.starts_with("~~~")
}

/// A fence longer than any run of backticks in the code.
fn code_fence(text: &str) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    "`".repeat(longest.max(2) + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::provenance::StructureSource;
    use crate::model::{BoundingBox, DocumentFormat, DocumentMetadata, DocumentNode, NodeKind};
    use crate::model::{PaginationBasis, PaginationProvenance};
    use crate::structure::StructureResult;

    fn test_metadata() -> DocumentMetadata {
        DocumentMetadata {
            format: DocumentFormat::Docx,
            page_count: 1,
            page_count_provenance: PaginationProvenance::observed(PaginationBasis::PhysicalPages),
            page_dimensions: vec![],
            encrypted: false,
            text_extraction_allowed: true,
            file_size: 1024,
            title: None,
        }
    }

    fn make_node(kind: NodeKind) -> DocumentNode {
        DocumentNode {
            kind,
            bbox: BoundingBox::new(0.0, 0.0, 1.0, 0.02),
            confidence: 1.0,
            structure_source: StructureSource::HintAssembled,
            source_pages: 0..1,
            children: vec![],
            metadata: Default::default(),
        }
    }

    fn make_result(children: Vec<DocumentNode>) -> StructureResult {
        let mut root = make_node(NodeKind::Document);
        root.children = children;
        StructureResult {
            metadata: test_metadata(),
            root,
            artifacts: vec![],
            warnings: vec![],
            heuristic_pages: vec![],
        }
    }

    #[test]
    fn renders_heading_with_hashes() {
        let result = make_result(vec![make_node(NodeKind::Heading {
            level: 2,
            text: "Section".into(),
        })]);
        let md = render(&result);
        assert!(md.contains("## Section"));
    }

    #[test]
    fn renders_gfm_table() {
        let mut table = make_node(NodeKind::Table { rows: 2, cols: 2 });
        let mut row0 = make_node(NodeKind::TableRow);
        row0.children = vec![
            make_node(NodeKind::TableCell {
                row: 0,
                col: 0,
                rowspan: 1,
                colspan: 1,
                text: "A".into(),
            }),
            make_node(NodeKind::TableCell {
                row: 0,
                col: 1,
                rowspan: 1,
                colspan: 1,
                text: "B".into(),
            }),
        ];
        let mut row1 = make_node(NodeKind::TableRow);
        row1.children = vec![
            make_node(NodeKind::TableCell {
                row: 1,
                col: 0,
                rowspan: 1,
                colspan: 1,
                text: "1".into(),
            }),
            make_node(NodeKind::TableCell {
                row: 1,
                col: 1,
                rowspan: 1,
                colspan: 1,
                text: "2".into(),
            }),
        ];
        table.children = vec![row0, row1];

        let result = make_result(vec![table]);
        let md = render(&result);
        assert!(md.contains("| A"));
        assert!(md.contains("| ---"));
        assert!(md.contains("| 1"));
    }

    #[test]
    fn renders_ordered_list() {
        let mut list = make_node(NodeKind::List { ordered: true });
        list.children = vec![
            make_node(NodeKind::ListItem {
                text: "First".into(),
            }),
            make_node(NodeKind::ListItem {
                text: "Second".into(),
            }),
        ];
        let result = make_result(vec![list]);
        let md = render(&result);
        assert!(md.contains("1. First"));
        assert!(md.contains("2. Second"));
    }
}
