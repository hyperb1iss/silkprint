//! CLI integration tests for the `silkprint` binary.
//!
//! Uses `assert_cmd` + `predicates` for ergonomic process assertions.

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::NamedTempFile;
use tempfile::tempdir;

/// Build a `Command` for the silkprint binary with color disabled.
fn silkprint() -> Command {
    let bin_path = assert_cmd::cargo::cargo_bin!("silkprint");
    let mut cmd = Command::new(bin_path);
    cmd.arg("--color").arg("never");
    cmd
}

// ── Help & Info ──────────────────────────────────────────────────

#[test]
fn test_help() {
    silkprint()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("silkprint"));
}

#[test]
fn test_list_themes() {
    silkprint()
        .arg("--list-themes")
        .assert()
        .success()
        .stdout(predicate::str::contains("silk-light").and(predicate::str::contains("40")));
}

// ── Error cases ──────────────────────────────────────────────────

#[test]
fn test_missing_input() {
    // No input file — should fail because all modes except --list-themes require one.
    silkprint().assert().failure();
}

#[test]
fn test_nonexistent_file() {
    silkprint()
        .arg("nonexistent.md")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found").or(predicate::str::contains("not exist")));
}

#[test]
fn test_conflicting_flags() {
    silkprint()
        .arg("--quiet")
        .arg("--verbose")
        .arg("tests/fixtures/basic.md")
        .assert()
        .failure();
}

#[test]
fn test_nonexistent_theme() {
    silkprint()
        .arg("--theme")
        .arg("nonexistent")
        .arg("tests/fixtures/basic.md")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn test_nonexistent_custom_theme_path() {
    silkprint()
        .arg("--theme")
        .arg("missing-theme.toml")
        .arg("tests/fixtures/basic.md")
        .assert()
        .failure()
        .stderr(predicate::str::contains("missing-theme.toml"));
}

// ── Validation & Inspection modes ────────────────────────────────

#[test]
fn test_check_mode() {
    silkprint()
        .arg("--check")
        .arg("tests/fixtures/basic.md")
        .assert()
        .success();
}

#[test]
fn test_check_mode_lists_fixture() {
    silkprint()
        .arg("--check")
        .arg("tests/fixtures/lists.md")
        .assert()
        .success();
}

#[test]
fn test_dump_typst() {
    silkprint()
        .arg("--dump-typst")
        .arg("tests/fixtures/basic.md")
        .assert()
        .success()
        .stdout(predicate::str::contains("#set").or(predicate::str::contains("page")));
}

#[test]
fn test_dump_typst_resolves_relative_image_paths() {
    let dir = tempdir().expect("should create temp dir");
    let image_path = dir.path().join("badge.svg");
    let markdown_path = dir.path().join("doc.md");

    std::fs::write(
        &image_path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20"></svg>"#,
    )
    .expect("should write SVG fixture");
    std::fs::write(&markdown_path, "# Demo\n\n![Badge](badge.svg)\n")
        .expect("should write markdown fixture");

    silkprint()
        .arg("--dump-typst")
        .arg(&markdown_path)
        .assert()
        .success()
        .stdout(predicate::str::contains("image(\"badge.svg\")"));
}

// ── Render modes ─────────────────────────────────────────────────

#[test]
fn test_render_to_file() {
    let out = NamedTempFile::new().expect("should create tempfile");
    let out_path = out
        .path()
        .to_str()
        .expect("tempfile path should be valid UTF-8");

    silkprint()
        .arg("tests/fixtures/basic.md")
        .arg("-o")
        .arg(out_path)
        .assert()
        .success();

    let metadata = std::fs::metadata(out.path()).expect("output file should exist");
    assert!(metadata.len() > 0, "PDF output should be non-empty");
}

#[test]
fn test_render_reports_the_real_page_count() {
    let dir = tempdir().expect("should create temp dir");
    let out = dir.path().join("out.pdf");

    let stderr = silkprint()
        .arg("tests/fixtures/full-features.md")
        .arg("-o")
        .arg(&out)
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();

    let pages = lopdf::Document::load(&out)
        .expect("output should parse")
        .get_pages()
        .len();
    assert!(pages > 1, "fixture should span several pages");
    let stderr = String::from_utf8_lossy(&stderr);
    assert!(
        stderr.contains(&format!("({pages} pages,")),
        "expected {pages} pages in: {stderr}"
    );
}

#[test]
fn test_render_stdout() {
    let output = silkprint()
        .arg("tests/fixtures/basic.md")
        .arg("-o")
        .arg("-")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    assert!(!output.is_empty(), "stdout PDF bytes should be non-empty");
    // PDF files start with %PDF
    assert!(
        output.starts_with(b"%PDF"),
        "stdout output should be a valid PDF (starts with %PDF)"
    );
}

#[test]
fn test_pdf_from_standard_input() {
    let dir = tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("dot.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"/>"#,
    )
    .expect("write image");
    let body = "# From a pipe\n\n![a dot](dot.svg)\n";
    // Named or just noticed, with the subcommand or with only a PDF flag.
    for args in [
        &["pdf", "-", "-o", "out.pdf"][..],
        &["pdf", "-o", "out.pdf"],
        &["-", "-o", "out.pdf"],
        &["-o", "out.pdf"],
    ] {
        silkprint()
            .current_dir(dir.path())
            .args(args)
            .write_stdin(body)
            .assert()
            .success()
            .stderr(predicate::str::contains("image").not());
        let out = dir.path().join("out.pdf");
        let pdf = std::fs::read(&out).expect("PDF written");
        assert!(pdf.starts_with(b"%PDF"), "{args:?}");
        std::fs::remove_file(out).expect("remove PDF");
    }
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["dot.svg"], "nothing else is written");
}

#[test]
fn test_pdf_from_standard_input_goes_to_standard_output() {
    let output = silkprint()
        .args(["pdf", "-"])
        .write_stdin("# Piped through\n")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(output.starts_with(b"%PDF"));

    silkprint()
        .args(["pdf", "-", "--dump-typst"])
        .write_stdin("# Piped through\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("= Piped through"));
    silkprint()
        .args(["pdf", "-", "--check"])
        .write_stdin("# Piped through\n")
        .assert()
        .success()
        .stderr(predicate::str::contains("standard input validated"));
    silkprint()
        .args(["pdf", "-", "--open"])
        .write_stdin("# Piped through\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("needs a name"));
}

#[test]
fn test_pdf_without_input_is_an_error() {
    // An empty pipe, which is what a script leaves behind.
    silkprint()
        .arg("pdf")
        .write_stdin("")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No input file"));
}

#[test]
fn test_theme_flag() {
    silkprint()
        .arg("--theme")
        .arg("silk-light")
        .arg("--check")
        .arg("tests/fixtures/basic.md")
        .assert()
        .success();
}

#[test]
fn test_reads_standard_input() {
    for args in [&["-"][..], &[]] {
        silkprint()
            .args(args)
            .write_stdin("# Piped\n\nhello from a pipe\n")
            .assert()
            .success()
            .stdout(predicate::str::contains("hello from a pipe"));
    }
}

#[test]
fn test_directory_needs_a_terminal() {
    silkprint()
        .arg("tests")
        .assert()
        .failure()
        .stderr(predicate::str::contains("interactive terminal"));
}

#[test]
fn test_the_short_name_does_the_same() {
    for file in ["tests/fixtures/basic.md", "no-such-file.md"] {
        let long = silkprint().arg(file).output().expect("silkprint");
        let short = Command::new(assert_cmd::cargo::cargo_bin!("sp"))
            .arg(file)
            .output()
            .expect("sp");
        assert_eq!(short, long, "{file}");
    }
}
