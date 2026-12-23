//! What a document can and can't do to the PDF it becomes.
//!
//! A document is untrusted text. It must never run code or read files, and
//! one bad element must never cost the rest of the document.

use std::path::Path;

use lopdf::Document;
use silkprint::error::SilkprintError;
use silkprint::warnings::SilkprintWarning;
use silkprint::{RenderOptions, render};

/// Render `body` as `doc.md` inside `dir`, with a title page, and read the
/// text back out of the PDF.
fn render_text(body: &str, dir: &Path) -> Result<(String, Vec<SilkprintWarning>), SilkprintError> {
    let options = RenderOptions {
        title_page: Some(true),
        ..RenderOptions::default()
    };
    let (pdf, warnings) = render(body, Some(&dir.join("doc.md")), &options)?;
    let document = Document::load_mem(&pdf.bytes).expect("PDF should parse");
    let pages: Vec<u32> = document.get_pages().keys().copied().collect();
    let text = document.extract_text(&pages).expect("PDF text");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok((text, warnings))
}

/// Every place document text enters the Typst source, with `CODE` standing in
/// for an attempt to run something there.
const INJECTIONS: &[(&str, &str)] = &[
    ("text", "a CODE b"),
    ("entity", "a &#35;CODE b"),
    ("heading", "# CODE"),
    ("emphasis", "**CODE** *CODE* ~~CODE~~ ==CODE=="),
    ("inline math", "$CODE$"),
    ("code math", "$`CODE`$"),
    ("display math", "$$\nCODE\n$$"),
    ("math fence", "```math\nCODE\n```"),
    ("math fence that ends early", "```math\nx $ CODE $ y\n```"),
    ("inline math that ends early", "$x\\$ CODE \\$x$"),
    ("math through std", "$std.STDCODE$"),
    ("nested math through std", "$sqrt(std.STDCODE)$"),
    ("inline code", "`CODE`"),
    ("double backticks", "``CODE``"),
    ("stray backticks", "a \\` `CODE` b \\`"),
    ("fence", "```\nCODE\n```"),
    (
        "fence language",
        "~~~a```CODE\nx\n~~~\n\ny\n\n~~~a```CODE\nx\n~~~",
    ),
    ("mermaid source", "```mermaid\nCODE\n```"),
    ("html code", "<p><code>`CODE`</code></p>"),
    ("inline html code", "a <code>`CODE`</code> b"),
    ("html text", "<div>CODE</div>"),
    ("html link", "<p><a href='\")CODE(\"'>x</a></p>"),
    ("html image", "<p><img src='x\")CODE' alt='CODE'></p>"),
    ("html image width", "<img src='pic.svg' width='STDCODE%'>"),
    ("html table", "<table><tr><td>CODE</td></tr></table>"),
    ("link", "[CODE](<\")CODE(\">)"),
    ("wikilink", "[[a|CODE]] [[\")CODE]]"),
    ("image", "![CODE](<x\")CODE.png> \"CODE\")"),
    ("table", "| CODE |\n|---|\n| CODE |"),
    ("csv", "```csv\nCODE,b\n```"),
    ("list", "- CODE\n- [ ] CODE\n\n1. CODE"),
    ("description list", "CODE\n\n: CODE"),
    ("alert title", "> [!NOTE] CODE\n> body"),
    ("footnote", "x[^a] y[^CODE]\n\n[^a]: CODE"),
    (
        "front matter",
        "---\ntitle: |-\n  CODE\nsubtitle: |-\n  CODE\nauthor: |-\n  CODE\ndate: |-\n  CODE\n---\nx",
    ),
];

#[test]
fn documents_cannot_run_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("secret.txt"), "TOPSECRET").expect("write");
    let pixel = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;
    std::fs::write(dir.path().join("pic.svg"), pixel).expect("write");

    let attempt = |place: &str, body: &str, code: &str, evidence: &str| {
        let body = body
            .replace("STDCODE", code)
            .replace("CODE", &format!("#{code}"));
        match render_text(&body, dir.path()) {
            Ok((text, _)) if text.contains(evidence) => Some(format!("{place}: ran {code}")),
            Ok(_) => None,
            Err(err) => Some(format!("{place}: lost the document: {err:?}")),
        }
    };
    let broken: Vec<String> = std::thread::scope(|scope| {
        let attempts: Vec<_> = INJECTIONS
            .iter()
            .flat_map(|(place, body)| {
                [
                    ("read(\"secret.txt\")", "TOPSECRET"),
                    ("str(6*7*1001)", "42042"),
                ]
                .map(|(code, evidence)| scope.spawn(move || attempt(place, body, code, evidence)))
            })
            .collect();
        attempts
            .into_iter()
            .filter_map(|attempt| attempt.join().expect("render should not panic"))
            .collect()
    });
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

#[test]
fn a_formula_that_runs_code_is_shown_as_source() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (text, warnings) = render_text("before $#read(\"x\")$ after $x^2$", dir.path())
        .expect("one bad formula should not stop the document");

    assert!(text.contains("before #read(\"x\") after"), "{text}");
    assert!(
        matches!(
            warnings.as_slice(),
            [SilkprintWarning::MathUnsupported { formula, .. }] if formula == "#read(\"x\")"
        ),
        "{warnings:?}"
    );
}

/// Bodies that used to fail to compile, with the text the page must show.
const ODD_ELEMENTS: &[(&str, &str)] = &[
    ("H<sub>2</sub>(g)", "H2(g)"),
    ("- [ ] (optional) step", "(optional) step"),
    ("and/**or**", "and/or"),
    ("a `b` <b>c</b> d", "a b c d"),
    ("[link]() text", "link text"),
    ("<a name=\"top\"></a>\n\nbody", "body"),
    ("[[ ]] and [[a|b]]", "and b"),
    ("Two\nlines\n===", "Two lines"),
];

#[test]
fn odd_elements_never_cost_the_document() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Text comes back out of a PDF with spaces wherever the size changes.
    let squeezed = |text: &str| text.split_whitespace().collect::<String>();
    let mut failures = Vec::new();
    for (body, expected) in ODD_ELEMENTS {
        match render_text(body, dir.path()) {
            Ok((text, _)) if squeezed(&text).contains(&squeezed(expected)) => {}
            Ok((text, _)) => failures.push(format!("{body:?} printed {text:?}")),
            Err(error) => failures.push(format!("{body:?} lost the document: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    let long = format!("[link](https://example.com/{}) text", "x".repeat(8000));
    let (text, warnings) = render_text(&long, dir.path()).expect("a long address is not fatal");
    assert!(text.contains("link text"), "{text:?}");
    assert!(
        matches!(
            warnings[..],
            [SilkprintWarning::LinkValidationFailed { .. }]
        ),
        "{warnings:?}"
    );
}
