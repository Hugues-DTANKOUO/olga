//! Markdown renderer for PDF pages.
//!
//! Same placement as the [text renderer](super::spatial), with inline markers
//! for bold, italic and linked text. Tables are not detected: they show as
//! they are laid out on the page.

use super::pdf_grid::{GridConfig, PdfPage, Row, Run, render_pdf};
use crate::error::IdpResult;

/// Configuration of the markdown renderer.
pub type MarkdownConfig = GridConfig;
/// One rendered page.
pub type MarkdownPage = PdfPage;

/// Render every page of a PDF, blank ones included.
///
/// Fails when the document cannot be opened. A page that cannot be read
/// reports it in [`PdfPage::error`](MarkdownPage::error).
pub fn render_from_bytes(pdf: &[u8], config: &MarkdownConfig) -> IdpResult<Vec<MarkdownPage>> {
    render_pdf(pdf, config, "markdown", write_row)
}

/// Runs of one style that at most two columns keep apart are marked once.
fn merge_runs(runs: &[Run]) -> Vec<Run> {
    let mut sorted: Vec<&Run> = runs.iter().collect();
    sorted.sort_by_key(|run| run.start);

    let mut merged: Vec<Run> = Vec::new();
    for run in sorted {
        match merged.last_mut() {
            Some(last)
                if last.is_bold == run.is_bold
                    && last.is_italic == run.is_italic
                    && last.link == run.link
                    && run.start <= last.end + 2 =>
            {
                last.end = last.end.max(run.end);
            }
            _ => merged.push(run.clone()),
        }
    }
    merged
}

fn write_row(row: &Row) -> String {
    let mut events: Vec<(usize, bool, String)> = Vec::new();
    for run in merge_runs(&row.runs) {
        let end = run.end.min(row.cells.len());
        if run.start >= end {
            continue;
        }
        let mut open = String::new();
        let mut close = String::new();
        if run.is_bold {
            open.push_str("**");
        }
        if run.is_italic {
            open.push('*');
        }
        if let Some(url) = &run.link {
            open.push('[');
            close = format!("]({url})");
        }
        if run.is_italic {
            close.push('*');
        }
        if run.is_bold {
            close.push_str("**");
        }
        events.push((run.start, true, open));
        events.push((end, false, close));
    }

    // Close events fire before open events at the same column so that
    // back-to-back runs (`**a****b**`) close `a` before opening `b`.
    events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    // Markdown markers (`**`, `*`, `[`, `](url)`) inflate the output string
    // without reserving grid cells. Left unchecked, every emission pushes
    // later text — including `|` table separators — further right, so a
    // bold header row no longer lines up with the plain rows below it.
    //
    // We compensate by treating the INTER-run whitespace as the budget
    // for marker overhead:
    //
    //   - An OPEN marker first backfills into trailing spaces already
    //     emitted to `result` (so the run's visible text can start
    //     exactly at its grid column). Any unreclaimed length is carried
    //     forward as `skip_spaces`, to be absorbed by following spaces
    //     AFTER the run closes.
    //   - A CLOSE marker adds its own length to `skip_spaces`, then the
    //     outer loop consumes subsequent space cells until the debt
    //     clears.
    //
    // Critically, `skip_spaces` is ONLY allowed to consume whitespace
    // that sits OUTSIDE any active run. Spaces between words inside a
    // bold run (`**Quarterly Engineering Report**`) are content, not
    // padding — swallowing them would corrupt the text itself. The
    // `run_depth` counter tracks how many runs are currently open, so
    // consumption only happens when `run_depth == 0`. If a run's drift
    // can't be reclaimed before the next non-space sentinel arrives,
    // it becomes permanent rightward drift — which is intrinsic to
    // markers like `**` that have no zero-width representation.
    let mut result = String::with_capacity(row.cells.len() + events.len() * 6);
    let mut skip_spaces: usize = 0;
    let mut run_depth: usize = 0;
    let mut event_idx = 0;

    for (col, &ch) in row.cells.iter().enumerate() {
        while event_idx < events.len() && events[event_idx].0 == col {
            let (_, is_open, marker) = &events[event_idx];
            let marker_len = marker.chars().count();
            if *is_open {
                // Reclaim as many trailing spaces as possible so the
                // opening marker sits in the gap before the run rather
                // than pushing everything right.
                let mut reclaimed = 0usize;
                while reclaimed < marker_len && result.ends_with(' ') {
                    result.pop();
                    reclaimed += 1;
                }
                skip_spaces += marker_len - reclaimed;
                result.push_str(marker);
                run_depth += 1;
            } else {
                result.push_str(marker);
                skip_spaces += marker_len;
                run_depth = run_depth.saturating_sub(1);
            }
            event_idx += 1;
        }

        if run_depth == 0 && skip_spaces > 0 {
            if ch == ' ' {
                // Outside any run, a trailing space pays down marker debt.
                skip_spaces -= 1;
                continue;
            }
            // Outside a run but non-space content arrives — debt becomes
            // permanent drift (markers like `**` have no zero-width form).
            skip_spaces = 0;
        }
        result.push(ch);
    }

    // Flush any trailing close events that fire past the last cell — they
    // can't consume spaces (there are none) but must still be written so
    // the run is well-formed.
    while event_idx < events.len() {
        result.push_str(&events[event_idx].2);
        event_idx += 1;
    }

    result.trim_end().to_string()
}
