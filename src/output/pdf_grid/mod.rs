//! Character-grid layout of PDF pages, shared by the text and markdown
//! renderers.
//!
//! Every glyph keeps the place it has on the page: glyphs are grouped into
//! words by distance, and words and ruling lines are mapped onto a grid of
//! characters. Nothing semantic is detected. The two renderers only differ in
//! how they write a finished [`Row`].

mod layout;
mod words;

use std::sync::Arc;
use std::time::{Duration, Instant};

use pdf_oxide::PdfDocument;

use crate::error::IdpResult;
use crate::formats::pdf::annotations::{UriLink, uri_links};
use crate::formats::pdf::glyphs::{GlyphGroup, QuarterTurn, Rect, page_glyphs, visible_box};
use crate::formats::pdf::guard::guarded;
use crate::formats::pdf::metadata;
use crate::formats::pdf::resources::load_page;
use crate::model::PageDimensions;

use super::rules::{PdfSegment, extract_pdf_segments};
use layout::lay_out;
pub(crate) use layout::{Row, Run};
use words::{Fonts, Word, group_into_words};

/// Configuration of the PDF text and markdown renderers.
#[derive(Debug, Clone, Default)]
pub struct GridConfig {
    /// Grid width in characters; 0 derives it from the text of each page.
    pub target_cols_override: usize,
    /// Print the time spent in each step to stderr.
    pub profile: bool,
}

/// One rendered PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfPage {
    /// 0-based page index.
    pub page_number: u32,
    /// Rendered lines. Empty when the page holds no text.
    pub lines: Vec<String>,
    /// Why the text of this page could not be read, if it could not.
    pub error: Option<String>,
}

/// Text of a page that is read in one direction.
struct Block {
    words: Vec<Word>,
    rules: Vec<PdfSegment>,
}

/// Render every page of a PDF, blank ones included.
pub(super) fn render_pdf(
    pdf_bytes: &[u8],
    config: &GridConfig,
    name: &str,
    write_row: fn(&Row) -> String,
) -> IdpResult<Vec<PdfPage>> {
    guarded(|| render_pages(pdf_bytes, config, name, write_row))
}

fn render_pages(
    pdf_bytes: &[u8],
    config: &GridConfig,
    name: &str,
    write_row: fn(&Row) -> String,
) -> IdpResult<Vec<PdfPage>> {
    let mut profile = Profile::default();
    let doc = profile.time("parse", || metadata::open(pdf_bytes.to_vec()))?;
    let page_count = profile.time("page_count", || metadata::page_count(&doc))?;

    // The emphasis of the whole document has to be known before any page is
    // written: in a document set in bold, bold is not emphasis.
    let mut fonts = Fonts::default();
    let pages: Vec<Result<Vec<Block>, String>> = (0..page_count)
        .map(|page_idx| read_page(&doc, page_idx, &mut fonts, &mut profile))
        .collect();
    let (bold_is_normal, italic_is_normal) = fonts.dominant_styles();

    let mut rendered = Vec::with_capacity(page_count);
    for (page_idx, blocks) in pages.into_iter().enumerate() {
        let (blocks, error) = match blocks {
            Ok(blocks) => (blocks, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let mut lines = Vec::new();
        for mut block in blocks {
            for word in &mut block.words {
                word.is_bold ^= bold_is_normal;
                word.is_italic ^= italic_is_normal;
            }
            let rows = profile.time("layout", || {
                lay_out(block.words, &block.rules, config.target_cols_override)
            });
            profile.time("write", || lines.extend(rows.iter().map(write_row)));
        }
        rendered.push(PdfPage {
            page_number: page_idx as u32,
            lines,
            error,
        });
    }

    if config.profile {
        profile.print_stderr(name, page_count);
    }
    Ok(rendered)
}

fn read_page(
    doc: &PdfDocument,
    page_idx: usize,
    fonts: &mut Fonts,
    profile: &mut Profile,
) -> Result<Vec<Block>, String> {
    let page = load_page(doc, page_idx)?;
    // Only the JSON decoder reports how a page box was repaired.
    let dims = metadata::extract_page_dims(doc, page_idx, &mut Vec::new());
    let glyphs = profile.time("glyphs", || page_glyphs(doc, page_idx, &page, &dims))?;
    let mut groups = glyphs.groups;
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let links = profile
        .time("links", || uri_links(doc, &page.dict))
        .unwrap_or_default();

    // The direction most of the text runs in shapes the page and carries its
    // ruling lines; what runs another way is written after it.
    let is_upright = |group: &GlyphGroup| !group.turn.is_sideways_on(&dims);
    groups.sort_by_key(|group| std::cmp::Reverse((group.glyphs.len(), is_upright(group))));
    let mut blocks = Vec::with_capacity(groups.len());
    for (position, group) in groups.iter().enumerate() {
        let mut words = profile.time("words", || group_into_words(&group.glyphs, fonts));
        attach_links(&mut words, &links, group.turn);
        let rules = if position == 0 {
            profile.time("rules", || visible_rules(doc, page_idx, &dims, group.turn))
        } else {
            Vec::new()
        };
        blocks.push(Block { words, rules });
    }
    Ok(blocks)
}

/// Link the words whose centre lies inside a link annotation.
fn attach_links(words: &mut [Word], links: &[UriLink], turn: QuarterTurn) {
    if links.is_empty() {
        return;
    }
    let links: Vec<(Rect, Arc<str>)> = links
        .iter()
        .map(|link| {
            let rect = (link.x0, link.y0, link.x1 - link.x0, link.y1 - link.y0);
            (turn.apply_rect(rect), Arc::from(link.url.as_str()))
        })
        .collect();
    for word in words {
        let (x, y) = (word.x + word.w / 2.0, word.y + word.h / 2.0);
        word.link = links
            .iter()
            .find(|((left, bottom, width, height), _)| {
                x >= *left && x <= left + width && y >= *bottom && y <= bottom + height
            })
            .map(|(_, url)| Arc::clone(url));
    }
}

/// Ruling lines in the frame of `turn`, cut to the visible page.
fn visible_rules(
    doc: &PdfDocument,
    page_idx: usize,
    dims: &PageDimensions,
    turn: QuarterTurn,
) -> Vec<PdfSegment> {
    let (left, bottom, width, height) = visible_box(dims, turn);
    let (right, top) = (left + width, bottom + height);
    extract_pdf_segments(doc, page_idx)
        .into_iter()
        .filter_map(|segment| {
            let (ax, ay) = turn.apply(segment.x0, segment.y0);
            let (bx, by) = turn.apply(segment.x1, segment.y1);
            let is_visible = ax.min(bx) <= right
                && ax.max(bx) >= left
                && ay.min(by) <= top
                && ay.max(by) >= bottom;
            is_visible.then(|| PdfSegment {
                x0: ax.clamp(left, right),
                y0: ay.clamp(bottom, top),
                x1: bx.clamp(left, right),
                y1: by.clamp(bottom, top),
            })
        })
        .collect()
}

#[derive(Default)]
struct Profile {
    steps: Vec<(&'static str, Duration)>,
}

impl Profile {
    fn time<T>(&mut self, step: &'static str, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = work();
        let spent = start.elapsed();
        match self.steps.iter_mut().find(|(name, _)| *name == step) {
            Some((_, total)) => *total += spent,
            None => self.steps.push((step, spent)),
        }
        result
    }

    fn print_stderr(&self, name: &str, pages: usize) {
        let total: Duration = self.steps.iter().map(|(_, spent)| *spent).sum();
        let total_ms = total.as_secs_f64() * 1000.0;
        eprintln!("  Profile ({name}): {pages} pages, {total_ms:.1}ms");
        for (step, spent) in &self.steps {
            let ms = spent.as_secs_f64() * 1000.0;
            let share = 100.0 * ms / total_ms.max(f64::MIN_POSITIVE);
            eprintln!("    {step:<12} {ms:>9.1}ms  ({share:>5.1}%)");
        }
    }
}
