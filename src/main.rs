// SPDX-License-Identifier: Apache-2.0

//! Olga CLI — the command-line interface for document processing.
//!
//! Wires together format detection, decoding, structure extraction, and output
//! rendering into a single `olga` command.

mod cli;
mod commands;
mod console;

use std::error::Error;
use std::fs;
use std::path::Path;
use std::time::Instant;

use clap::Parser;

use olga::api::{Format, Warning, decoder_for, detect_file_format};
use olga::model::{DocumentNode, NodeKind};
use olga::output::{OutputFormat, json, md_tree, prim_spatial, text_tree};
use olga::structure::{StructureConfig, StructureEngine};
use olga::traits::DecodeResult;

use cli::{Cli, Commands};
#[cfg(feature = "compress")]
use console::print_result;
use console::{Console, write_result};

fn main() {
    let cli = Cli::parse();
    let console = Console::new(&cli);
    if let Err(err) = run(&cli, &console) {
        console.error(err);
        std::process::exit(1);
    }
}

fn run(cli: &Cli, console: &Console) -> Result<(), Box<dyn Error>> {
    let format = cli.output_format()?;
    let result = match &cli.command {
        None => return process(cli, format, console),
        Some(Commands::Inspect { input }) => json_string(&commands::inspect(input)?, cli)?,
        Some(Commands::Search {
            input,
            query,
            page,
            limit,
        }) => json_string(&commands::search(input, query, *page, *limit)?, cli)?,
        // `--format` chooses between text and markdown for one page. The
        // summary of all pages is always JSON.
        Some(Commands::Pages { input, page }) => {
            match commands::pages(input, *page, format == OutputFormat::Markdown)? {
                commands::PagesOutput::Summary(summary) => json_string(&summary, cli)?,
                commands::PagesOutput::PageText(text) => text,
            }
        }
        #[cfg(feature = "compress")]
        Some(Commands::Compress {
            input,
            level,
            target_size,
            threads,
        }) => {
            let output = cli.output.as_deref();
            let report = commands::compress(input, output, *level, *target_size, *threads)?;
            // `--output` names the compressed file, not the report.
            return print_result(&json_string(&report, cli)?);
        }
    };
    write_result(cli, &result)
}

// ---------------------------------------------------------------------------
// Process command (default)
// ---------------------------------------------------------------------------

fn process(cli: &Cli, output: OutputFormat, console: &Console) -> Result<(), Box<dyn Error>> {
    let input = cli
        .input
        .as_ref()
        .ok_or("no input file specified (usage: olga <file>)")?;
    let start = Instant::now();
    let data =
        fs::read(input).map_err(|err| format!("cannot read '{}': {err}", input.display()))?;
    let format = detect_file_format(&data, input)?;

    let result = match format {
        // The text of a PDF is laid out straight from its glyphs.
        #[cfg(feature = "pdf")]
        Format::Pdf if output != OutputFormat::Json => {
            process_pdf_text(cli, input, &data, output, console)?
        }
        _ => process_decoded(cli, input, data, format, output, console)?,
    };

    write_result(cli, &result)?;
    let total = start.elapsed().as_millis();
    match &cli.output {
        Some(path) => {
            let size = console::format_size(result.len() as u64);
            console.done(format!("{total}ms · {size} · {}", path.display()));
        }
        None => console.done(format!("{total}ms")),
    }
    Ok(())
}

#[cfg(feature = "pdf")]
fn process_pdf_text(
    cli: &Cli,
    input: &Path,
    data: &[u8],
    output: OutputFormat,
    console: &Console,
) -> Result<String, Box<dyn Error>> {
    let config = olga::output::spatial::SpatialConfig {
        profile: cli.profile,
        ..Default::default()
    };
    let start = Instant::now();
    let pages = if output == OutputFormat::Markdown {
        olga::output::markdown::render_from_bytes(data, &config)?
    } else {
        olga::output::spatial::render_from_bytes(data, &config)?
    };
    console.header(input, Format::Pdf, pages.len(), data.len());
    console.step(format!("Rendering ({output}) "), start.elapsed());

    for page in &pages {
        if let Some(err) = &page.error {
            console.warning(format!("page {}: {err}", page.page_number + 1));
        }
    }
    let blank = pages
        .iter()
        .filter(|page| page.lines.is_empty() && page.error.is_none())
        .count();
    if blank > 0 {
        let total = pages.len();
        console.warning(format!(
            "{blank} of {total} pages hold no text; if they are scans, they need OCR"
        ));
    }

    // Every page after the first gets its mark, blank ones too, so that the
    // marks count the pages.
    let mut text = String::new();
    if pages.iter().all(|page| page.lines.is_empty()) {
        return Ok(text);
    }
    for page in &pages {
        if page.page_number > 0 && output == OutputFormat::Markdown {
            text.push_str("\n---\n\n");
        } else if page.page_number > 0 {
            text.push_str(&format!("\n--- page {} ---\n\n", page.page_number + 1));
        }
        for line in &page.lines {
            text.push_str(line);
            text.push('\n');
        }
    }
    Ok(text)
}

fn process_decoded(
    cli: &Cli,
    input: &Path,
    data: Vec<u8>,
    format: Format,
    output: OutputFormat,
    console: &Console,
) -> Result<String, Box<dyn Error>> {
    let size = data.len();
    let start = Instant::now();
    let decoded = decoder_for(format)?.decode(data)?;
    console.header(input, format, decoded.metadata.page_count, size);
    console.step("Decoding ", start.elapsed());

    let is_office = matches!(format, Format::Docx | Format::Xlsx);
    let start = Instant::now();
    let rendered = match output {
        OutputFormat::Text if is_office => prim_spatial::render_text(&decoded.primitives),
        OutputFormat::Markdown if is_office => prim_spatial::render_markdown(&decoded.primitives),
        _ => return process_structure(cli, decoded, output, console),
    };
    console.step(format!("Rendering ({output}) "), start.elapsed());
    report_warnings(cli, &decoded.warnings, console);
    Ok(rendered)
}

fn process_structure(
    cli: &Cli,
    decoded: DecodeResult,
    output: OutputFormat,
    console: &Console,
) -> Result<String, Box<dyn Error>> {
    let start = Instant::now();
    let engine = StructureEngine::new(StructureConfig::default()).with_default_detectors();
    let structure = engine.structure(decoded);
    console.step("Structure detection ", start.elapsed());

    let mut stats = ElementStats::default();
    stats.count(&structure.root);
    for (count, name) in [
        (stats.tables, "tables"),
        (stats.paragraphs, "paragraphs"),
        (stats.headings, "headings"),
        (stats.lists, "lists"),
    ] {
        if count > 0 {
            console.detail(format!("{count} {name}"));
        }
    }

    let start = Instant::now();
    let rendered = match output {
        OutputFormat::Json => json_string(&json::render(&structure), cli)?,
        OutputFormat::Text => text_tree::render(&structure),
        OutputFormat::Markdown => md_tree::render(&structure),
    };
    console.step(format!("Rendering ({output}) "), start.elapsed());
    report_warnings(cli, &structure.warnings, console);
    Ok(rendered)
}

fn report_warnings(cli: &Cli, warnings: &[Warning], console: &Console) {
    if cli.verbose {
        for warning in warnings {
            console.warning(warning);
        }
    } else if !warnings.is_empty() {
        let count = warnings.len();
        console.detail(format!("{count} warnings (--verbose lists them)"));
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Pretty- or compact-print a JSON value based on the CLI flags.
fn json_string(value: &serde_json::Value, cli: &Cli) -> Result<String, serde_json::Error> {
    if cli.should_pretty_print() {
        serde_json::to_string_pretty(value)
    } else {
        serde_json::to_string(value)
    }
}

#[derive(Default)]
struct ElementStats {
    tables: u32,
    paragraphs: u32,
    headings: u32,
    lists: u32,
}

impl ElementStats {
    fn count(&mut self, node: &DocumentNode) {
        match &node.kind {
            NodeKind::Table { .. } => self.tables += 1,
            NodeKind::Paragraph { .. } => self.paragraphs += 1,
            NodeKind::Heading { .. } => self.headings += 1,
            NodeKind::List { .. } => self.lists += 1,
            _ => {}
        }
        for child in &node.children {
            self.count(child);
        }
    }
}
