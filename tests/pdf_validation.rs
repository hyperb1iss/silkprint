//! PDF structural validation tests.
//!
//! Renders fixtures to PDF bytes via the public `render()` API, then
//! parses and inspects the output with `lopdf`.

use std::path::Path;

use lopdf::Document;
use silkprint::{PaperSize, RenderOptions, ThemeSource, render};

/// Render a fixture file to raw PDF bytes.
fn render_fixture_to_pdf(name: &str) -> Vec<u8> {
    let path = format!("tests/fixtures/{name}");
    let input = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("fixture '{path}' should exist: {e}"));
    let options = RenderOptions::default();
    let (pdf, _warnings) =
        render(&input, Some(Path::new(&path)), &options).expect("render should produce PDF bytes");
    pdf.bytes
}

// ── Structure ────────────────────────────────────────────────────

#[test]
fn test_pdf_valid_structure() {
    let bytes = render_fixture_to_pdf("basic.md");
    Document::load_mem(&bytes).expect("PDF should parse successfully with lopdf");
}

#[test]
fn test_pdf_has_pages() {
    let bytes = render_fixture_to_pdf("basic.md");
    let doc = Document::load_mem(&bytes).expect("PDF should parse");

    // The catalog's /Pages tree must contain at least one /Page object.
    let pages = doc.get_pages();
    assert!(
        !pages.is_empty(),
        "PDF should contain at least one page, found 0"
    );
}

// ── Metadata ─────────────────────────────────────────────────────

#[test]
fn test_pdf_metadata() {
    let bytes = render_fixture_to_pdf("basic.md");
    let doc = Document::load_mem(&bytes).expect("PDF should parse");

    // The trailer should reference an /Info dictionary.
    // Typst always embeds document metadata when #set document() is used.
    let has_info = doc.trailer.get(b"Info").is_ok();

    // Even if Info isn't in the trailer, check for XMP metadata stream
    // (Typst may use XMP instead of the classic Info dict).
    let has_xmp = doc
        .objects
        .values()
        .any(|obj| format!("{obj:?}").contains("Metadata"));

    assert!(
        has_info || has_xmp,
        "PDF should contain metadata (Info dict or XMP stream)"
    );
}

// ── Fonts ────────────────────────────────────────────────────────

#[test]
fn test_pdf_fonts_embedded() {
    let bytes = render_fixture_to_pdf("basic.md");
    let doc = Document::load_mem(&bytes).expect("PDF should parse");

    // Scan all objects for /Type /Font entries — at least one font
    // must be embedded for the document to render text.
    let font_count = doc
        .objects
        .values()
        .filter(|obj| {
            if let lopdf::Object::Dictionary(dict) = obj {
                dict.get(b"Type")
                    .is_ok_and(|v| matches!(v, lopdf::Object::Name(n) if n == b"Font"))
            } else {
                false
            }
        })
        .count();

    assert!(
        font_count > 0,
        "PDF should have at least one embedded font, found {font_count}"
    );
}

// ── Minimal fixture ──────────────────────────────────────────────

#[test]
fn test_pdf_minimal_renders() {
    let bytes = render_fixture_to_pdf("minimal.md");
    let doc = Document::load_mem(&bytes).expect("minimal PDF should parse");
    assert!(
        !doc.get_pages().is_empty(),
        "minimal PDF should have at least one page"
    );
}

#[test]
fn test_pdf_full_features_renders() {
    let bytes = render_fixture_to_pdf("full-features.md");
    let doc = Document::load_mem(&bytes).expect("full-features PDF should parse");
    assert!(
        !doc.get_pages().is_empty(),
        "full-features PDF should have at least one page"
    );
}

#[test]
fn test_pdf_math_fixture_renders() {
    let bytes = render_fixture_to_pdf("math.md");
    let doc = Document::load_mem(&bytes).expect("math PDF should parse");
    assert!(
        !doc.get_pages().is_empty(),
        "math PDF should have at least one page"
    );
}

// ── Typography ───────────────────────────────────────────────────

#[test]
fn test_pdf_titles_never_hyphenate() {
    let title = "Hydroponic Gardening Fundamentals: Understanding Environmental Controls";
    let markdown =
        format!("---\ntitle: \"{title}\"\nsubtitle: \"{title}\"\ntoc: true\n---\n\n# {title}\n");
    let options = RenderOptions {
        theme: ThemeSource::BuiltIn("silk-light".to_string()),
        paper: Some(PaperSize::A5),
        ..RenderOptions::default()
    };
    let (pdf, _warnings) = render(&markdown, None, &options).expect("render should succeed");
    let doc = Document::load_mem(&pdf.bytes).expect("PDF should parse");

    let pages: Vec<u32> = doc.get_pages().into_keys().collect();
    assert_eq!(pages.len(), 3, "expected title page, contents, and body");
    let text = doc.extract_text(&pages).expect("text should extract");
    assert!(text.contains("Gardening"), "title should survive: {text}");
    assert!(
        !text.contains(['-', '\u{ad}', '\u{2010}']),
        "titles should break between words only: {text}"
    );
}

// ── Front matter ─────────────────────────────────────────────────

/// Width and height of the first page in points.
fn page_size(markdown: &str, options: &RenderOptions) -> (f32, f32) {
    let (pdf, _warnings) = render(markdown, None, options).expect("render should succeed");
    let doc = Document::load_mem(&pdf.bytes).expect("PDF should parse");
    let page = *doc.get_pages().values().next().expect("a page");
    let corners = doc
        .get_dictionary(page)
        .and_then(|page| page.get(b"MediaBox"))
        .and_then(lopdf::Object::as_array)
        .expect("the page has a size");
    let side = |at: usize| corners[at].as_float().expect("a number").round();
    (side(2), side(3))
}

#[test]
fn test_front_matter_picks_the_paper_unless_told_otherwise() {
    let letter = "---\npaper: Letter\n---\n\n# Hi\n";
    let mut options = RenderOptions::default();
    assert_eq!(page_size("# Hi\n", &options), (595.0, 842.0));
    assert_eq!(page_size(letter, &options), (612.0, 792.0));
    options.paper = Some(PaperSize::A5);
    assert_eq!(page_size(letter, &options), (420.0, 595.0));
}

#[test]
fn test_front_matter_from_other_programs_still_makes_a_pdf() {
    for fields in [
        "lang: en-US",
        "lang: klingon",
        "author: [Ada, Bo]",
        "author:\n  - name: Ada\n  - name: Bo",
        "toc: true\ntoc-depth: 0",
        "toc: \"yes\"\nlayout: post\ntags: [a, b]",
    ] {
        let markdown = format!("---\n{fields}\n---\n\n# Hi\n");
        let result = render(&markdown, None, &RenderOptions::default());
        assert!(result.is_ok(), "{fields}: {:?}", result.err());
    }
}

#[test]
fn the_header_of_a_long_table_is_on_every_page() {
    let rows = "| cell | cell |\n".repeat(120);
    let html = "<tr><td>cell<td>cell".repeat(120);
    for table in [
        format!("| NAME | `USE` |\n|---|---|\n{rows}"),
        format!("<table><tr><th>NAME<th><code>USE</code>{html}</table>\n"),
    ] {
        let (pdf, _) = render(&table, None, &RenderOptions::default()).expect("a PDF");
        let doc = Document::load_mem(&pdf.bytes).expect("PDF should parse");
        let pages: Vec<u32> = doc.get_pages().into_keys().collect();
        assert!(pages.len() > 2, "{pages:?}");
        for page in pages {
            let text = doc.extract_text(&[page]).expect("text");
            assert!(
                text.contains("NAME") && text.contains("USE"),
                "{page}: {text}"
            );
        }
    }
}

/// The text of each page of a document.
fn text_of_pages(markdown: &str) -> Vec<String> {
    let (pdf, _) = render(markdown, None, &RenderOptions::default()).expect("a PDF");
    let doc = Document::load_mem(&pdf.bytes).expect("PDF should parse");
    let pages = doc.get_pages().into_keys();
    pages
        .map(|page| doc.extract_text(&[page]).expect("text"))
        .collect()
}

#[test]
fn a_header_taller_than_the_page_leaves_room_for_the_rows() {
    let question = "Please say in your own words what happened. ".repeat(20);
    let others = "| x ".repeat(7);
    let rows = format!("| CELL {others}|\n").repeat(30);
    let line = "|---".repeat(8);
    let pages = text_of_pages(&format!("| {question} {others}|\n{line}|\n{rows}"));
    let cells: usize = pages.iter().map(|page| page.matches("CELL").count()).sum();
    assert_eq!(cells, 30);
    assert!(pages.len() < 8, "{} pages", pages.len());
}

#[test]
fn notes_in_a_header_are_counted_once() {
    let rows = "| a | b |\n".repeat(120);
    let pages = text_of_pages(&format!(
        "| NAME[^1] | USE |\n|---|---|\n{rows}\nAfter[^2]\n\n[^1]: FIRST\n[^2]: SECOND\n"
    ));
    let notes: usize = pages.iter().map(|page| page.matches("FIRST").count()).sum();
    assert!(pages.len() > 2 && notes == 1, "{notes} notes");
}

#[test]
fn a_header_of_two_rows_is_drawn() {
    let table = "<table><thead><tr><th rowspan=2>REGION<th colspan=2>YEAR<tr><th>Q1<th>Q2\
        <tbody><tr><td>North<td>10<td>20</table>\n";
    let pages = text_of_pages(table);
    for word in ["REGION", "YEAR", "Q1", "Q2", "North", "20"] {
        assert!(pages.concat().contains(word), "{word}: {pages:?}");
    }
}

/// Long code is laid out in portions, and no line may get lost between them.
#[test]
fn every_line_of_long_code_is_there() {
    let code: Vec<String> = (0..420).map(|n| format!("let line{n}x = {n};")).collect();
    let text = text_of_pages(&format!("```rust\n{}\n```\n", code.join("\n"))).concat();
    let missing: Vec<usize> = (0..420)
        .filter(|n| text.matches(&format!("line{n}x")).count() != 1)
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn empty_lines_at_the_end_of_a_portion_take_their_room() {
    let pages = |empty: std::ops::Range<usize>| {
        let lines: Vec<String> = (1..=2000)
            .map(|n| {
                if empty.contains(&(n % 50)) {
                    String::new()
                } else {
                    format!("line{n}x")
                }
            })
            .collect();
        text_of_pages(&format!("```\n{}\n```\n", lines.join("\n")))
    };
    // Lines 50, 100, and so on are the last of their portions.
    let [last, middle] = [0..1, 25..26].map(pages);
    assert_eq!(last.len(), middle.len());
    let ends = |pages: &[String]| pages.last().map(|page| page.matches("line").count());
    let difference = ends(&last)
        .unwrap_or(0)
        .abs_diff(ends(&middle).unwrap_or(0));
    assert!(difference <= 2, "{difference} lines");
}

#[test]
fn letters_that_no_font_has_are_named() {
    let warnings_for = |markdown: &str| -> Vec<String> {
        let (_, warnings) = render(markdown, None, &RenderOptions::default()).expect("a PDF");
        warnings.iter().map(ToString::to_string).collect()
    };
    // From a plane that nobody uses.
    let warnings = warnings_for("A \u{a4d2f} in \u{a4d2f} text\n");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("no font has") && warnings[0].contains('\u{a4d2f}'));
    let none: [String; 0] = [];
    assert_eq!(
        warnings_for("Žluťoučký kůň, Ωμέγα, привет, ∑ → ✓ 💜\n"),
        none
    );
    // Not in what nobody sees.
    let hidden = "---\nlang: en\n---\n\n[text](https://example.com/\u{a4d2f})\n";
    assert_eq!(warnings_for(hidden), none);
}

#[test]
fn hebrew_and_arabic_run_from_right_to_left() {
    let source = |markdown: &str| {
        let (source, _) =
            silkprint::render_to_typst(markdown, &RenderOptions::default()).expect("source");
        source.contains("dir: rtl")
    };
    assert!(source(
        "# שלום\n\nזה מבחן עם `code` ו־[link](https://example.com).\n"
    ));
    assert!(source("مرحبا بالعالم\n"));
    assert!(!source(
        "The word שלום means peace, and a lot more than that.\n"
    ));
    assert!(!source("---\nlang: ja\n---\n\n日本語\n"));
}

#[test]
fn code_runs_from_left_to_right_in_any_language() {
    let code = "```\nCODE});\n```\n";
    let hebrew = "# שלום\n\nזה מבחן של טקסט עם קוד.\n\n";
    for start in [
        hebrew.to_string(),
        format!("---\nlang: he\n---\n\n{hebrew}"),
    ] {
        let text = text_of_pages(&format!("{start}{code}\n`INLINE./`\n")).concat();
        assert!(text.contains("CODE});"), "{text}");
        assert!(text.contains("INLINE./"), "{text}");
    }
}
