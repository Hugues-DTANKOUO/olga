use crate::model::{HintKind, Primitive, PrimitiveKind};

/// Logical "story" the block came from.
///
/// DOCX (and other OOXML-style formats) emit several independent narrative
/// streams into one document: the linear body text, plus chrome stories for
/// page headers, page footers, footnotes/endnotes, and sidebars/comments.
/// Each story is its own coordinate space — a table inside a footer is a
/// distinct table from any table in the body, even though both wear
/// `TableHeader { col: 0 }` hints with `row = 0`.
///
/// We carry the story tag through to the renderer so a contiguous run of
/// table cells stops at any story boundary. Without this, the body table's
/// row 0 and the footer table's row 0 land in the same grid and the footer
/// columns overwrite the body columns (this was the visible defect on
/// memo.docx — "Confidential" / "Page 1 of 1" overwriting
/// "Expense category" / "Up to $500").
///
/// Apache POI's `XWPFWordExtractor`, python-docx's `Section.header/.footer`
/// object graph, and Mammoth's "drop chrome" default all keep these
/// streams in separate output regions. Tracking the story here is olga's
/// equivalent: same data, segregated rendering.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockStory {
    Body,
    Header,
    Footer,
    Footnote,
    Sidebar,
}

/// Position of a block in a table.
#[derive(Clone, Copy)]
pub(super) struct Cell {
    pub(super) table: Option<u32>,
    pub(super) row: u32,
    pub(super) col: u32,
}

#[derive(Clone, Copy)]
pub(super) struct ListItem {
    pub(super) depth: u8,
    pub(super) ordered: bool,
    pub(super) group: Option<u32>,
    pub(super) number: Option<i32>,
}

/// A text block extracted from a primitive, with semantic info from hints.
pub(super) struct Block {
    pub(super) text: String,
    pub(super) is_bold: bool,
    pub(super) is_italic: bool,
    pub(super) heading_level: u8,
    pub(super) cell: Option<Cell>,
    pub(super) list_item: Option<ListItem>,
    /// Links as a URL and the words it is set on, `None` for the whole text.
    pub(super) links: Vec<(String, Option<String>)>,
    pub(super) story: BlockStory,
}

// ---------------------------------------------------------------------------
// Block extraction
// ---------------------------------------------------------------------------

pub(super) fn extract_blocks(prims: &[&Primitive]) -> Vec<Block> {
    let mut blocks = Vec::new();

    for prim in prims {
        let (content, is_bold, is_italic) = match &prim.kind {
            PrimitiveKind::Text {
                content,
                is_bold,
                is_italic,
                ..
            } => {
                if content.trim().is_empty() {
                    continue;
                }
                (content.trim().to_string(), *is_bold, *is_italic)
            }
            _ => continue,
        };

        let mut heading_level: u8 = 0;
        let mut position: Option<(u32, u32)> = None;
        let mut list_item: Option<ListItem> = None;
        let mut links = Vec::new();
        // Default story is Body; a chrome hint upgrades it. If a primitive
        // carries several chrome hints we pick the most specific in
        // priority order (Footnote > Sidebar > Footer > Header). This order
        // never matters in practice — `attach_docx_media_structural_hints`
        // only attaches one chrome hint per primitive — but the tie-break
        // is deterministic anyway so the renderer can't flip on it.
        let mut story = BlockStory::Body;

        for hint in &prim.hints {
            match &hint.kind {
                HintKind::Heading { level } => heading_level = *level,
                HintKind::TableCell { row, col, .. } | HintKind::TableHeader { row, col, .. } => {
                    position = Some((*row, *col));
                }
                HintKind::ListItem {
                    depth,
                    ordered,
                    list_group,
                    number,
                } => {
                    list_item = Some(ListItem {
                        depth: *depth,
                        ordered: *ordered,
                        group: *list_group,
                        number: *number,
                    });
                }
                HintKind::Link { url, text } => links.push((url.clone(), text.clone())),
                HintKind::PageHeader if story == BlockStory::Body => {
                    story = BlockStory::Header;
                }
                HintKind::PageFooter if matches!(story, BlockStory::Body | BlockStory::Header) => {
                    story = BlockStory::Footer;
                }
                HintKind::Sidebar if !matches!(story, BlockStory::Footnote) => {
                    story = BlockStory::Sidebar;
                }
                HintKind::Footnote { .. } => {
                    story = BlockStory::Footnote;
                }
                _ => {}
            }
        }

        blocks.push(Block {
            text: content,
            is_bold,
            is_italic,
            heading_level,
            cell: position.map(|(row, col)| Cell {
                table: prim.table_id(),
                row,
                col,
            }),
            list_item,
            links,
            story,
        });
    }

    blocks
}
