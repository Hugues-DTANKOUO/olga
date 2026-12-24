//! What the CLI writes: the result on stdout or in a file, everything about
//! the run on stderr.

use std::fmt::Display;
use std::fs;
use std::io::{ErrorKind, IsTerminal, Write};
use std::path::Path;
use std::time::Duration;

use crate::cli::Cli;

const CYAN: &str = "36";
const GREEN: &str = "32";
const RED: &str = "31";
const YELLOW: &str = "33";

/// Progress and diagnostics on stderr, silent with `--quiet`.
pub struct Console {
    is_quiet: bool,
    has_color: bool,
}

impl Console {
    pub fn new(cli: &Cli) -> Self {
        // https://no-color.org: any non-empty value turns colours off.
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        Self {
            is_quiet: cli.quiet,
            has_color: !cli.no_color && !no_color && std::io::stderr().is_terminal(),
        }
    }

    fn paint(&self, color: &str, text: impl Display) -> String {
        if self.has_color {
            format!("\x1b[{color}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn header(&self, input: &Path, format: impl Display, pages: impl Display, bytes: usize) {
        self.line('┌', format!("olga v{}", env!("CARGO_PKG_VERSION")));
        let name = input.file_name().unwrap_or_default().to_string_lossy();
        let size = format_size(bytes as u64);
        self.line('│', format!("{name} · {format} · {pages} pages · {size}"));
    }

    pub fn step(&self, name: impl Display, spent: Duration) {
        self.line('├', format!("{name:·<26} {}ms", spent.as_millis()));
    }

    pub fn detail(&self, text: impl Display) {
        self.line('│', format!("  {text}"));
    }

    pub fn done(&self, text: impl Display) {
        let done = self.paint(GREEN, "Done");
        self.line('└', format!("{done} · {text}"));
    }

    fn line(&self, corner: char, text: String) {
        if !self.is_quiet {
            eprintln!("  {} {text}", self.paint(CYAN, corner));
        }
    }

    pub fn warning(&self, text: impl Display) {
        if !self.is_quiet {
            eprintln!("{} {text}", self.paint(YELLOW, "warning:"));
        }
    }

    /// Shown even with `--quiet`: the command failed.
    pub fn error(&self, text: impl Display) {
        eprintln!("{} {text}", self.paint(RED, "error:"));
    }
}

/// Write the result of a command to `--output`, or to stdout.
pub fn write_result(cli: &Cli, result: &str) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = &cli.output {
        return fs::write(path, result)
            .map_err(|err| format!("cannot write '{}': {err}", path.display()).into());
    }
    print_result(result)
}

/// Write the result of a command to stdout.
pub fn print_result(result: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut stdout = std::io::stdout().lock();
    let written = stdout.write_all(result.as_bytes()).and_then(|()| {
        if !result.ends_with('\n') {
            stdout.write_all(b"\n")?;
        }
        stdout.flush()
    });
    match written {
        // The reader has seen enough, as `head` does.
        Err(err) if err.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => Ok(written?),
    }
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
