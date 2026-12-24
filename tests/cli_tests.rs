//! End-to-end integration tests for the `olga` CLI.
//!
//! Each test invokes the compiled `olga` binary via [`assert_cmd`] against a
//! fixture from the corpus, then asserts on the JSON payload or the exit
//! status. These tests cover Brick E — the `inspect` / `search` / `pages`
//! subcommands — and keep the default `olga <file>` processing path unbroken.

mod support;

use std::path::PathBuf;

use assert_cmd::Command;
use serde_json::Value;

#[allow(dead_code)]
fn corpus(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
        .join(path)
}

/// Run `olga` with the given args and parse stdout as JSON. Panics with the
/// full output on failure so diagnostics are visible in CI.
#[allow(dead_code)]
fn run_json(args: &[&str]) -> Value {
    let output = Command::cargo_bin("olga")
        .expect("olga binary must build")
        .args(args)
        .output()
        .expect("olga CLI must exec");
    assert!(
        output.status.success(),
        "olga {args:?} exited with {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    serde_json::from_str(&stdout).expect("stdout must be JSON")
}

// ---------------------------------------------------------------------------
// inspect
// ---------------------------------------------------------------------------

#[cfg(feature = "pdf")]
#[test]
fn inspect_emits_enriched_metadata_with_health_report() {
    let pdf = corpus("pdf/structured_report.pdf");
    let json = run_json(&["inspect", pdf.to_str().unwrap()]);

    // Core metadata fields stay stable.
    assert_eq!(json["format"], "PDF");
    assert!(json["page_count"].as_u64().unwrap() >= 1);
    assert_eq!(json["encrypted"], false);

    // Brick D — processability report is embedded.
    let health = &json["processability"];
    let verdict = health["health"].as_str().unwrap();
    assert!(matches!(verdict, "ok" | "degraded"));
    assert_eq!(health["is_processable"], true);
    assert!(health["blockers"].as_array().unwrap().is_empty());
    assert_eq!(health["pages_total"], json["page_count"]);

    // Content counts are present and numeric.
    let counts = &json["counts"];
    assert!(counts["warnings"].as_u64().is_some());
    assert!(counts["images"].as_u64().is_some());
    assert!(counts["links"].as_u64().is_some());
    assert!(counts["tables"].as_u64().is_some());
    assert!(counts["pages_with_content"].as_u64().is_some());
}

#[cfg(all(feature = "docx", feature = "html", feature = "pdf", feature = "xlsx"))]
#[test]
fn inspect_for_every_format_reports_health() {
    for path in [
        "pdf/structured_report.pdf",
        "docx/project_status.docx",
        "xlsx/employee_directory.xlsx",
        "html/complex_report.html",
    ] {
        let p = corpus(path);
        let json = run_json(&["inspect", p.to_str().unwrap()]);
        let verdict = json["processability"]["health"].as_str().unwrap();
        assert!(
            matches!(verdict, "ok" | "degraded"),
            "{path} unexpectedly blocked: {:?}",
            json["processability"]["blockers"]
        );
    }
}

// ---------------------------------------------------------------------------
// search
// ---------------------------------------------------------------------------

#[cfg(feature = "pdf")]
#[test]
fn search_returns_hits_with_snippets() {
    let pdf = corpus("pdf/structured_report.pdf");
    let json = run_json(&["search", pdf.to_str().unwrap(), "the"]);

    assert_eq!(json["query"], "the");
    assert!(json["page_filter"].is_null());

    let hits = json["hits"].as_array().unwrap();
    assert!(!hits.is_empty(), "expected at least one hit for 'the'");
    for hit in hits {
        // All required fields are present per hit.
        let snippet = hit["snippet"].as_str().unwrap();
        let match_text = hit["match"].as_str().unwrap();
        assert!(
            snippet.to_lowercase().contains(&match_text.to_lowercase()),
            "snippet must contain the match: snippet={snippet:?} match={match_text:?}"
        );
        assert!(hit["page"].as_u64().is_some());
        assert!(hit["line"].as_u64().is_some());
        assert!(hit["col_start"].as_u64().is_some());
    }
}

#[cfg(feature = "pdf")]
#[test]
fn search_limit_truncates_hits_but_keeps_total_before_limit() {
    let pdf = corpus("pdf/structured_report.pdf");
    let full = run_json(&["search", pdf.to_str().unwrap(), "the"]);
    let full_count = full["hits"].as_array().unwrap().len();

    if full_count < 2 {
        return; // degenerate fixture — skip rather than fake a trimmed case.
    }

    let limited = run_json(&["search", pdf.to_str().unwrap(), "the", "--limit", "1"]);
    assert_eq!(limited["hits"].as_array().unwrap().len(), 1);
    assert_eq!(
        limited["total_before_limit"].as_u64().unwrap() as usize,
        full_count,
        "total_before_limit must reflect the unclipped count"
    );
}

#[cfg(feature = "pdf")]
#[test]
fn search_page_filter_restricts_to_that_page() {
    let pdf = corpus("pdf/structured_report.pdf");
    let json = run_json(&["search", pdf.to_str().unwrap(), "the", "--page", "1"]);
    assert_eq!(json["page_filter"].as_u64().unwrap(), 1);
    for hit in json["hits"].as_array().unwrap() {
        assert_eq!(hit["page"].as_u64().unwrap(), 1);
    }
}

#[cfg(feature = "pdf")]
#[test]
fn search_empty_query_returns_no_hits() {
    let pdf = corpus("pdf/structured_report.pdf");
    let json = run_json(&["search", pdf.to_str().unwrap(), ""]);
    assert!(json["hits"].as_array().unwrap().is_empty());
    assert_eq!(json["hit_count"].as_u64().unwrap(), 0);
}

// ---------------------------------------------------------------------------
// pages
// ---------------------------------------------------------------------------

#[cfg(feature = "pdf")]
#[test]
fn pages_summary_lists_every_page_with_char_counts() {
    let pdf = corpus("pdf/structured_report.pdf");
    let json = run_json(&["pages", pdf.to_str().unwrap()]);
    let total = json["page_count"].as_u64().unwrap();
    let entries = json["pages"].as_array().unwrap();
    assert_eq!(entries.len() as u64, total);
    for (i, entry) in entries.iter().enumerate() {
        assert_eq!(entry["page"].as_u64().unwrap() as usize, i + 1);
        assert!(entry["char_count"].as_u64().is_some());
        assert!(entry["has_content"].as_bool().is_some());
        assert!(entry["image_count"].as_u64().is_some());
        assert!(entry["link_count"].as_u64().is_some());
        assert!(entry["table_count"].as_u64().is_some());
    }
}

#[cfg(feature = "pdf")]
#[test]
fn pages_single_page_emits_rendered_text() {
    let pdf = corpus("pdf/structured_report.pdf");
    let output = Command::cargo_bin("olga")
        .expect("olga binary must build")
        .args(["pages", pdf.to_str().unwrap(), "--page", "1"])
        .output()
        .expect("olga CLI must exec");
    assert!(output.status.success());
    let body = String::from_utf8(output.stdout).expect("utf-8");
    // Not JSON — raw text body on stdout.
    assert!(serde_json::from_str::<Value>(&body).is_err());
    assert!(
        body.ends_with('\n'),
        "trailing newline for pipe-friendliness"
    );
    assert!(!body.trim().is_empty(), "page 1 must have content");
}

#[cfg(feature = "pdf")]
#[test]
fn pages_out_of_range_fails_with_nonzero_exit() {
    let pdf = corpus("pdf/structured_report.pdf");
    let output = Command::cargo_bin("olga")
        .expect("olga binary must build")
        .args(["pages", pdf.to_str().unwrap(), "--page", "9999"])
        .output()
        .expect("olga CLI must exec");
    assert!(!output.status.success(), "out-of-range must exit non-zero");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("out of range"),
        "stderr must explain the failure: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// non-regression: default process command still works
// ---------------------------------------------------------------------------

#[cfg(feature = "pdf")]
#[test]
fn default_process_command_still_produces_json() {
    let pdf = corpus("pdf/structured_report.pdf");
    let output = Command::cargo_bin("olga")
        .expect("olga binary must build")
        .args([pdf.to_str().unwrap(), "--compact", "--quiet"])
        .output()
        .expect("olga CLI must exec");
    assert!(
        output.status.success(),
        "default `olga <file>` command must still succeed"
    );
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    let json: Value = serde_json::from_str(&stdout).expect("default output must be JSON");
    // The default payload carries the structure tree, not the Brick E shape.
    assert!(json.is_object() || json.is_array());
}

// ---------------------------------------------------------------------------
// compress
// ---------------------------------------------------------------------------

#[cfg(feature = "compress")]
#[test]
fn compress_writes_a_readable_document_and_reports() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli_compress");
    std::fs::create_dir_all(&folder).unwrap();
    let input = folder.join("report.pdf");
    std::fs::copy(corpus("pdf/multi_page_stress.pdf"), &input).unwrap();
    let input = input.to_str().unwrap();

    let json = run_json(&[
        "compress",
        input,
        "--level",
        "lossless",
        "--target-size",
        "1MB",
    ]);
    assert_eq!(json["level"], "lossless");
    assert_eq!(json["target_met"], true);
    let output = json["output"].as_str().unwrap();
    assert!(output.ends_with("report.compressed.pdf"), "{output}");
    let size = std::fs::metadata(output).unwrap().len();
    assert_eq!(json["compressed_size"], size);
    assert!(size < json["original_size"].as_u64().unwrap());

    #[cfg(feature = "pdf")]
    {
        let text = |path| run_json(&["search", path, "the"])["hits"].clone();
        assert_eq!(text(input), text(output));
    }

    // `-o` names the compressed document. The report still goes to stdout.
    let chosen = folder.join("chosen.pdf");
    let chosen_path = chosen.to_str().unwrap();
    let json = run_json(&["compress", input, "-o", chosen_path, "--threads", "1"]);
    let written = std::fs::read(&chosen).unwrap();
    assert!(written.starts_with(b"%PDF-"));
    assert_eq!(json["compressed_size"], written.len());

    // The original is never replaced.
    let mut command = Command::cargo_bin("olga").unwrap();
    command
        .args(["compress", input, "-o", input])
        .assert()
        .failure();
}

// ---------------------------------------------------------------------------
// options every command shares
// ---------------------------------------------------------------------------

#[cfg(feature = "pdf")]
fn report() -> String {
    corpus("pdf/structured_report.pdf").display().to_string()
}

#[cfg(feature = "pdf")]
#[test]
fn output_file_is_honoured_by_every_command() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let report = report();
    let commands: [&[&str]; 4] = [
        &["inspect", &report],
        &["search", &report, "the"],
        &["pages", &report],
        &["pages", &report, "--page", "1"],
    ];
    for (index, command) in commands.iter().enumerate() {
        let file = dir.join(format!("result-{index}"));
        let _ = std::fs::remove_file(&file);
        let output = Command::cargo_bin("olga")
            .unwrap()
            .args(*command)
            .arg("-o")
            .arg(&file)
            .output()
            .unwrap();
        assert!(output.status.success(), "{command:?}");
        assert!(output.stdout.is_empty(), "{command:?}");
        assert!(!std::fs::read(&file).unwrap().is_empty(), "{command:?}");
    }
}

#[cfg(feature = "pdf")]
#[test]
fn an_unknown_format_is_refused_by_every_command() {
    let report = report();
    for command in [&["pages", &report][..], &["inspect", &report], &[&report]] {
        let output = Command::cargo_bin("olga")
            .unwrap()
            .args(command)
            .args(["--format", "foo"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{command:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("unknown format 'foo'"));
    }
}

#[cfg(feature = "pdf")]
#[test]
fn diagnostics_have_no_colour_outside_a_terminal() {
    let output = Command::cargo_bin("olga")
        .unwrap()
        .arg(report())
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Done"), "{stderr}");
    assert!(!stderr.contains('\x1b'), "{stderr:?}");
}

#[cfg(all(feature = "pdf", unix))]
#[test]
fn a_reader_that_stops_early_is_not_an_error() {
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_olga"))
        .args(["pages", &report()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    assert!(output.stderr.is_empty());
}

#[cfg(feature = "pdf")]
#[test]
fn a_scan_is_reported_and_its_pages_are_counted() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let write = |name: &str, contents: [&str; 3]| {
        let path = dir.join(name);
        let pdf = contents
            .iter()
            .fold(support::pdf::Pdf::new(), |pdf, content| {
                pdf.page("", content)
            });
        std::fs::write(&path, pdf.build()).unwrap();
        path
    };
    let run = |path: &PathBuf| {
        let output = Command::cargo_bin("olga")
            .unwrap()
            .arg(path)
            .args(["-f", "text"])
            .output()
            .unwrap();
        assert!(output.status.success());
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    let (stdout, stderr) = run(&write("scan", ["", "", ""]));
    assert_eq!(stdout.trim(), "");
    assert!(stderr.contains("3 pages"), "{stderr}");
    assert!(stderr.contains("3 of 3 pages hold no text"), "{stderr}");

    let text = support::pdf::text_at(72.0, 700.0, "Second");
    let (stdout, stderr) = run(&write("mixed", ["", &text, ""]));
    assert_eq!(stdout, "\n--- page 2 ---\n\nSecond\n\n--- page 3 ---\n\n");
    assert!(stderr.contains("2 of 3 pages hold no text"), "{stderr}");
}
