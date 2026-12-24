//! `olga compress`

use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use olga::compress::{CompressOptions, CompressionLevel, compress_pdf};

use crate::cli::Level;

/// Compress `input` into `output`, and return what was done.
///
/// Without `output`, the document is written next to the original, as
/// `name.compressed.pdf`. The original is never replaced.
pub fn compress(
    input: &Path,
    output: Option<&Path>,
    level: Level,
    target_size: Option<usize>,
    threads: NonZeroUsize,
) -> Result<Value, Box<dyn std::error::Error>> {
    let output = output.map_or_else(|| default_output(input), Path::to_path_buf);
    let data = fs::read(input).map_err(|e| format!("cannot read '{}': {e}", input.display()))?;
    if is_same_file(input, &output) {
        return Err("the output would replace the original: choose another file".into());
    }

    let level = match level {
        Level::Lossless => CompressionLevel::Lossless,
        Level::Balanced => CompressionLevel::Balanced,
        Level::Small => CompressionLevel::Small,
    };
    let mut options = CompressOptions::new(level);
    options.target_size = target_size;
    options.threads = threads;
    let result = compress_pdf(&data, &options)
        .map_err(|e| format!("cannot compress '{}': {e}", input.display()))?;
    fs::write(&output, &result.data)
        .map_err(|e| format!("cannot write '{}': {e}", output.display()))?;

    let mut report = json!({ "output": output.to_string_lossy(), "level": level });
    if let (Value::Object(report), Value::Object(details)) =
        (&mut report, serde_json::to_value(&result.report)?)
    {
        report.extend(details);
    }
    Ok(report)
}

fn default_output(input: &Path) -> PathBuf {
    input.with_extension("compressed.pdf")
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Read a size such as `900000`, `500KB` or `4.5MB`.
///
/// Mail and forms count in either thousands or 1024s without saying so:
/// thousands always fit both.
pub fn parse_size(text: &str) -> Result<usize, String> {
    let lower = text.trim().to_ascii_lowercase();
    let digits = lower.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == ' ');
    let unit = match lower[digits.len()..].trim() {
        "" | "b" | "o" => 1.0,
        "k" | "kb" | "ko" => 1e3,
        "m" | "mb" | "mo" => 1e6,
        "g" | "gb" | "go" => 1e9,
        unit => return Err(format!("unknown unit '{unit}' (use KB, MB or GB)")),
    };
    match digits.parse::<f64>() {
        Ok(number) if number > 0.0 && number * unit < 1e15 => Ok((number * unit) as usize),
        _ => Err("expected a size such as 500KB or 4.5MB".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_size;

    #[test]
    fn sizes_are_read_with_their_unit() {
        assert_eq!(parse_size("900000"), Ok(900_000));
        assert_eq!(parse_size("500KB"), Ok(500_000));
        assert_eq!(parse_size(" 4.5 mb "), Ok(4_500_000));
        assert_eq!(parse_size("2Mo"), Ok(2_000_000));
        for wrong in ["", "MB", "-3MB", "0", "4XB", "nan", "inf", "1e30GB"] {
            assert!(parse_size(wrong).is_err(), "{wrong}");
        }
    }
}
