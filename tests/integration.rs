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
fn a_broken_link_fails_the_check_that_looks_for_it() {
    let dir = tempdir().expect("tempdir");
    let doc = dir.path().join("doc.md");
    let check = |text: &str, args: &[&str]| {
        std::fs::write(&doc, text).expect("write");
        silkprint().arg(&doc).arg("--check").args(args).assert()
    };
    check("[here](doc.md)", &["--validate-links"]).success();
    check("[gone](gone.md)", &[]).success();
    check("[gone](gone.md)", &["--validate-links"])
        .code(1)
        .stderr(predicate::str::contains("Broken links in"));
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

// ── Output ───────────────────────────────────────────────────────

/// Messages quote documents, which may hold anything.
#[test]
fn test_messages_never_control_the_terminal() {
    const EVIL: &str = "\u{1b}]0;title\u{7}\u{1b}[31mred\u{9b}2J";
    let dir = tempfile::tempdir().expect("tempdir");
    let file = |name: &str, content: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, content).expect("write");
        path.display().to_string()
    };
    let good = file("good.md", "# Good\n");
    let front_matter = file("front.md", &format!("---\ntitle: {EVIL}\n---\n# hi\n"));
    let theme = file("theme.toml", &format!("[meta]\nname = \"{EVIL}\n"));
    let named = file("named.md", &format!("---\ntheme: \"{EVIL}\"\n---\n"));
    let name = file(&format!("{EVIL}.md"), "# Good\n");
    let broken = file(&format!("{EVIL}-links.md"), "[gone](gone.md)\n");
    let missing = format!("{EVIL}-missing.md");
    for args in [
        vec!["--check", &front_matter],
        vec!["--check", "--theme", &theme, &good],
        vec!["--check", "--theme", EVIL, &good],
        vec!["--check", "--paper", EVIL, &good],
        vec!["--check", &named],
        vec!["--check", &name],
        vec!["--check", "--validate-links", &broken],
        vec!["pdf", &name],
        vec!["pdf", "-v", &name],
        vec![&missing],
        vec!["--check", &missing],
    ] {
        let output = silkprint()
            .current_dir(dir.path())
            .args(&args)
            .output()
            .expect("runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.is_empty(), "{args:?} should say something");
        let harmful = |ch: char| ch.is_control() && !matches!(ch, '\n' | '\t');
        assert!(!stderr.contains(harmful), "{args:?}: {stderr:?}");
    }
}

/// `silkprint long.md | head` is no mistake.
#[test]
fn test_readers_may_stop_early() {
    use std::process::Stdio;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("long.md");
    std::fs::write(&path, "A line of text.\n\n".repeat(50_000)).expect("write");
    let path = path.display().to_string();
    for args in [vec![path.as_str()], vec!["--dump-typst", &path]] {
        let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin!("silkprint"))
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("starts");
        drop(child.stdout.take());
        let output = child.wait_with_output().expect("ends");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        assert_eq!(stderr, "", "{args:?}");
    }
}

/// On Linux a file can have any name without a slash or a zero in it.
#[cfg(target_os = "linux")]
#[test]
fn test_names_can_be_any_bytes() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tempfile::tempdir().expect("tempdir");
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9.md");
    std::fs::write(dir.path().join(name), "# Menu\n").expect("write");
    silkprint()
        .arg(dir.path().join(name))
        .assert()
        .success()
        .stdout(predicate::str::contains("Menu"));
    silkprint()
        .current_dir(dir.path())
        .arg("pdf")
        .arg(name)
        .assert()
        .success();
    let made = std::ffi::OsStr::from_bytes(b"caf\xe9.pdf");
    assert!(dir.path().join(made).is_file());
}

#[test]
fn completions_know_both_names() {
    for (shell, short_name) in [
        ("bash", " silkprint sp\n"),
        ("zsh", "#compdef silkprint sp\n"),
        ("fish", "complete -c sp --wraps silkprint\n"),
    ] {
        silkprint()
            .args(["completions", shell])
            .assert()
            .success()
            .stdout(predicate::str::contains(short_name).and(predicate::str::contains("theme")));
    }
}

#[test]
fn the_manual_page_lists_the_options() {
    silkprint()
        .arg("man")
        .assert()
        .success()
        .stdout(predicate::str::starts_with(".ie").and(predicate::str::contains("\\-\\-theme")));
}

#[test]
fn a_pdf_cannot_be_made_from_a_pdf() {
    let dir = tempdir().expect("tempdir");
    let input = dir.path().join("paper.pdf");
    std::fs::write(&input, "%PDF-1.7\n%%EOF\n").expect("write");
    silkprint()
        .arg(&input)
        .arg("-o")
        .arg(dir.path().join("out.pdf"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("paper.pdf is a PDF already"));
}
