use std::collections::HashMap;

use super::blocks::{Block, BlockStory, ListItem};
use super::tables::render_table;

pub(super) fn render_blocks(blocks: &[Block], out: &mut String, markdown: bool) {
    let mut numbering = ListNumbering::default();
    let mut i = 0;
    while i < blocks.len() {
        if blocks[i].cell.is_some() {
            let run = blocks[i..].iter().take_while(|b| b.cell.is_some()).count();
            for table in split_tables(&blocks[i..i + run]) {
                ensure_blank_line(out);
                render_table(&table, out, markdown);
            }
            numbering = ListNumbering::default();
            i += run;
            continue;
        }

        let block = &blocks[i];
        if block.list_item.is_none() {
            numbering.interrupt();
        }
        render_block(block, &mut numbering, out, markdown);
        i += 1;
    }
}

/// Split a run of cells into the tables they belong to, in order of
/// appearance.
///
/// Cells of a nested table arrive in the middle of its parent, and cells of
/// two side-by-side sheet tables alternate row by row, so the table id
/// decides. Without one, a new table starts where the story changes (a table
/// in a page footer is not the body table above it) or where rows restart.
fn split_tables(run: &[Block]) -> Vec<Vec<&Block>> {
    let mut tables: Vec<Vec<&Block>> = Vec::new();
    let mut by_id: HashMap<u32, usize> = HashMap::new();
    let mut anonymous: Option<(usize, BlockStory, u32)> = None;

    for block in run {
        let Some(cell) = block.cell else { continue };
        let next = tables.len();
        let index = match (cell.table, anonymous) {
            (Some(id), _) => *by_id.entry(id).or_insert(next),
            (None, Some((index, story, row))) if story == block.story && row <= cell.row => index,
            (None, _) => next,
        };
        if cell.table.is_none() {
            anonymous = Some((index, block.story, cell.row));
        }
        if index == next {
            tables.push(Vec::new());
        }
        tables[index].push(block);
    }
    tables
}

fn render_block(block: &Block, numbering: &mut ListNumbering, out: &mut String, markdown: bool) {
    if block.heading_level > 0 {
        ensure_blank_line(out);
        if markdown {
            let level = block.heading_level.min(6) as usize;
            out.extend(std::iter::repeat_n('#', level));
            out.push(' ');
        }
        out.push_str(&block.text);
    } else if let Some(item) = block.list_item {
        out.extend(std::iter::repeat_n("   ", item.depth as usize));
        let number = item.ordered.then(|| numbering.next(&item));
        if !already_prefixed(&block.text) {
            match number {
                Some(n) => out.push_str(&format!("{n}. ")),
                None => out.push_str("- "),
            }
        }
        out.push_str(&inline_text(block, markdown));
    } else {
        ensure_blank_line(out);
        let text = inline_text(block, markdown);
        if markdown && starts_like_markup(&text) {
            out.push('\\');
        }
        out.push_str(&text);
    }
    out.push('\n');
}

fn inline_text(block: &Block, markdown: bool) -> String {
    if markdown {
        format_inline_markdown(block)
    } else {
        block.text.clone()
    }
}

/// Running numbers of ordered lists, per list and depth.
#[derive(Default)]
struct ListNumbering {
    counters: HashMap<(Option<u32>, u8), i32>,
}

impl ListNumbering {
    fn next(&mut self, item: &ListItem) -> i32 {
        let (group, depth) = (item.group, item.depth);
        self.counters.retain(|&(g, d), _| g != group || d <= depth);
        let counter = self.counters.entry((group, depth)).or_default();
        *counter = item.number.unwrap_or(counter.saturating_add(1));
        *counter
    }

    /// A list the source does not identify ends at the next paragraph.
    fn interrupt(&mut self) {
        self.counters.retain(|(group, _), _| group.is_some());
    }
}

/// Apply inline Markdown formatting (bold, italic, links).
pub(super) fn format_inline_markdown(block: &Block) -> String {
    let marker = match (block.is_bold, block.is_italic) {
        (true, true) => "***",
        (true, false) => "**",
        (false, true) => "*",
        (false, false) => "",
    };
    let text = format!("{marker}{}{marker}", inline_links(block));
    match block.links.iter().find(|(_, anchor)| anchor.is_none()) {
        Some((url, _)) => format!("[{text}]({url})"),
        None => text,
    }
}

/// The text with the links set on parts of it, which come in reading order.
fn inline_links(block: &Block) -> String {
    let mut out = String::with_capacity(block.text.len());
    let mut rest = block.text.as_str();
    for (url, anchor) in &block.links {
        if let Some(anchor) = anchor.as_deref()
            && let Some((before, after)) = rest.split_once(anchor)
        {
            out.push_str(before);
            out.push_str(&format!("[{anchor}]({url})"));
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// `true` when the text brings its own bullet or number ("- ", "1. ", "12) ").
fn already_prefixed(text: &str) -> bool {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let marker = if (1..=3).contains(&digits) {
        text[digits..].strip_prefix(['.', ')'])
    } else {
        text.strip_prefix(['-', '*', '•'])
    };
    marker.is_some_and(|rest| rest.starts_with(' '))
}

/// `true` when Markdown would read a plain paragraph as a heading, a quote or
/// a list item.
fn starts_like_markup(text: &str) -> bool {
    let after_hashes = text.trim_start_matches('#');
    let heading =
        (1..=6).contains(&(text.len() - after_hashes.len())) && after_hashes.starts_with(' ');
    heading || text.starts_with('>') || text.starts_with("- ") || text.starts_with("+ ")
}

pub(super) fn ensure_blank_line(out: &mut String) {
    if out.is_empty() {
        return;
    }
    if !out.ends_with("\n\n") {
        if out.ends_with('\n') {
            out.push('\n');
        } else {
            out.push_str("\n\n");
        }
    }
}
