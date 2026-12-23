//! Structure-based plain text renderer.
//!
//! Converts a [`StructureResult`] into plain text by walking the `DocumentNode`
//! tree.  Used for non-PDF formats (DOCX, HTML, XLSX) where the spatial
//! renderer (`spatial.rs`) cannot operate because there are no character-level
//! bounding boxes from pdf_oxide.
//!
//! Design philosophy: emit clean, readable plain text that preserves the
//! document's logical structure (headings, paragraphs, lists, tables) without
//! any markup.  Tables are rendered as aligned columns using Unicode box
//! drawing or simple ASCII separators.

use std::fmt::Write;

use crate::model::{DocumentNode, NodeKind};
use crate::structure::StructureResult;

use super::tree_layout::{
    code_lines, column_widths, ensure_blank_line, list_items, push_hanging, separate_list,
    table_rows,
};

/// Render a [`StructureResult`] as plain text.
pub fn render(result: &StructureResult) -> String {
    let mut out = String::new();
    let mut current_page: u32 = 0;
    let mut previous: Option<&DocumentNode> = None;
    for child in &result.root.children {
        let node_page = child.source_pages.start;
        if node_page > current_page {
            for p in current_page..node_page {
                ensure_blank_line(&mut out);
                out.push_str(&format!("--- page {} ---\n", p + 2));
            }
            out.push('\n');
            current_page = node_page;
        }
        separate_list(previous, child, &mut out);
        render_node(child, &mut out);
        previous = Some(child);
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

        NodeKind::Heading { text, .. } => {
            ensure_blank_line(out);
            out.push_str(text.trim());
            out.push('\n');
            ensure_blank_line(out);
        }

        NodeKind::Paragraph { text } => {
            ensure_blank_line(out);
            out.push_str(text.trim());
            out.push('\n');
        }

        NodeKind::List { ordered } => {
            for (depth, number, text) in list_items(node) {
                let indent = depth * 2;
                let marker = if *ordered {
                    format!("{number}. ")
                } else {
                    "- ".to_string()
                };
                out.extend(std::iter::repeat_n(' ', indent));
                out.push_str(&marker);
                push_hanging(out, text.trim(), indent + marker.len());
                out.push('\n');
            }
        }

        NodeKind::ListItem { text } => {
            // Standalone list item (shouldn't happen normally, but handle gracefully).
            out.push_str("- ");
            push_hanging(out, text.trim(), 2);
            out.push('\n');
        }

        NodeKind::Table { .. } => {
            ensure_blank_line(out);
            render_table(node, out);
            out.push('\n');
        }

        NodeKind::TableRow | NodeKind::TableCell { .. } => {
            // These are handled by render_table — skip if encountered at top level.
        }

        NodeKind::CodeBlock { text, .. } => {
            ensure_blank_line(out);
            out.push_str(code_lines(text));
            out.push('\n');
        }

        NodeKind::BlockQuote { text } => {
            ensure_blank_line(out);
            for line in text.lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
        }

        NodeKind::PageHeader { text } | NodeKind::PageFooter { text } => {
            // Skip headers/footers in plain text — they're repeated noise.
            let _ = text;
        }

        NodeKind::Footnote { id, text } => {
            out.push('[');
            out.push_str(id);
            out.push_str("] ");
            out.push_str(text.trim());
            out.push('\n');
        }

        NodeKind::Image { alt_text, .. } => {
            if let Some(alt) = alt_text
                && !alt.is_empty()
            {
                out.push_str("[Image: ");
                out.push_str(alt);
                out.push_str("]\n");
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
                line.push_str(&span.text);
                cursor = span.col_start + span.text.chars().count();
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
}

/// Render a table as aligned ASCII columns.
fn render_table(table: &DocumentNode, out: &mut String) {
    let rows: Vec<Vec<String>> = table_rows(table)
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| cell.trim().replace('\n', " "))
                .collect()
        })
        .collect();
    let widths = column_widths(&rows);

    for (index, row) in rows.iter().enumerate() {
        for (column, (cell, width)) in row.iter().zip(&widths).enumerate() {
            let separator = if column > 0 { " | " } else { "" };
            // Writing to a String cannot fail.
            let _ = write!(out, "{separator}{cell:<width$}");
        }
        out.push('\n');
        if index == 0 {
            for (column, width) in widths.iter().enumerate() {
                let separator = if column > 0 { "-+-" } else { "" };
                let _ = write!(out, "{separator}{:-<width$}", "");
            }
            out.push('\n');
        }
    }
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
    fn renders_heading_and_paragraph() {
        let result = make_result(vec![
            make_node(NodeKind::Heading {
                level: 1,
                text: "Title".into(),
            }),
            make_node(NodeKind::Paragraph {
                text: "Hello world.".into(),
            }),
        ]);
        let text = render(&result);
        assert!(text.contains("Title"));
        assert!(text.contains("Hello world."));
    }

    #[test]
    fn renders_list() {
        let mut list = make_node(NodeKind::List { ordered: false });
        list.children = vec![
            make_node(NodeKind::ListItem {
                text: "Alpha".into(),
            }),
            make_node(NodeKind::ListItem {
                text: "Beta".into(),
            }),
        ];
        let result = make_result(vec![list]);
        let text = render(&result);
        assert!(text.contains("- Alpha"));
        assert!(text.contains("- Beta"));
    }

    #[test]
    fn renders_table() {
        let mut table = make_node(NodeKind::Table { rows: 2, cols: 2 });
        let mut row0 = make_node(NodeKind::TableRow);
        row0.children = vec![
            make_node(NodeKind::TableCell {
                row: 0,
                col: 0,
                rowspan: 1,
                colspan: 1,
                text: "Name".into(),
            }),
            make_node(NodeKind::TableCell {
                row: 0,
                col: 1,
                rowspan: 1,
                colspan: 1,
                text: "Age".into(),
            }),
        ];
        let mut row1 = make_node(NodeKind::TableRow);
        row1.children = vec![
            make_node(NodeKind::TableCell {
                row: 1,
                col: 0,
                rowspan: 1,
                colspan: 1,
                text: "Alice".into(),
            }),
            make_node(NodeKind::TableCell {
                row: 1,
                col: 1,
                rowspan: 1,
                colspan: 1,
                text: "30".into(),
            }),
        ];
        table.children = vec![row0, row1];

        let result = make_result(vec![table]);
        let text = render(&result);
        assert!(text.contains("Name"));
        assert!(text.contains("Alice"));
        assert!(text.contains("---")); // separator
    }
}
