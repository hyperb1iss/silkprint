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

    assert!(text.contains("before $#read(“x”)$ after"), "{text}");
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
    // Comments that the JavaScript grammar never gets past.
    ("```js\nx = 1  /* one */\n```", "x = 1  /* one"),
    ("```html\n<script>\nx = 1  /* one\n*/\n```", "x = 1  /* one"),
    ("H<sub>2</sub>(g)", "H2(g)"),
    ("- [ ] (optional) step", "(optional) step"),
    ("and/**or**", "and/or"),
    ("a `b` <b>c</b> d", "a b c d"),
    ("[link]() text", "link text"),
    ("<a name=\"top\"></a>\n\nbody", "body"),
    ("[[ ]] and [[a|b]]", "and b"),
    ("Two\nlines\n===", "Two lines"),
    (
        "<ul><li>a<ol><li>b</li></ol></li><ul><li>c</li></ul></ul>",
        "a1.b◦c",
    ),
    (
        "<table><td><h3>a</h3><ul><li>b</li></ul>c</td></table>",
        "a•bc",
    ),
    ("<table><td>a<table><td>b</td></table></td></table>", "ab"),
    ("<a href='u'><h2>title</h2></a>", "title"),
    ("Press :hash: or :asterisk: now", "now"),
    ("PATH=$HOME/bin:$PATH here", "PATH=$HOME/bin:$PATH here"),
    ("| `a` | `b` |\n| --- | --- |\n| c | d |", "abcd"),
    (
        "<h1>say #linebreak(); <br> twice</h1>",
        "say #linebreak(); twice",
    ),
    ("---\n# Title\n---\n\ntext", "Titletext"),
    // Lists and formulas that split the paragraph around a link.
    (
        "<a href='u'><ul><li>x</li></ul>Docs</a> or ask",
        "xDocsorask",
    ),
    (
        "<a href='u'><ul><li>x</li></ul><b>Docs</b></a> or ask",
        "xDocsorask",
    ),
    (
        "<div><a href='u'><table><tr><td>x</td></tr></table>y</a> z</div>",
        "xyz",
    ),
    (
        "<p><a href='u'><details><summary>s</summary>d</details></a> z</p>",
        "sdz",
    ),
    ("[a $$x$$ b](u) c", "c"),
    ("- [$$x$$ y](u) z", "z"),
    ("[\u{AD}](u) text", "text"),
    ("<a href='b'><i><summary>s</summary>:rocket: z", "z"),
    // The color ends up in the picture as it is, quotes and all.
    (
        "```mermaid\ngraph TD\n  A-->B\n  style A fill:\"#f9f\"\n```",
        "graph TD",
    ),
    (
        "```mermaid\ngraph TD\n  A[a\u{1}b]-->B\n```\n\nafter",
        "after",
    ),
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

#[test]
fn deep_nesting_becomes_plain_text() {
    let nest = |open: &str, close: &str| {
        let (open, close) = (open.repeat(2_000), close.repeat(2_000));
        format!("{open}deep{close}\n\nafter")
    };
    let footnotes = |references: fn(usize) -> String| {
        let definitions: Vec<String> = (0..200)
            .map(|idx| format!("[^{idx}]: note{}", references(idx + 1)))
            .collect();
        format!(
            "deep[^0]\n\n{}\n\n[^200]: last\n\nafter",
            definitions.join("\n\n")
        )
    };
    let lists: Vec<String> = (0..300)
        .map(|level| format!("{}- item", "  ".repeat(level)))
        .collect();
    // Every one of these used to abort, hang or fail to compile.
    let shapes = [
        ("quotes", nest("> ", "")),
        (
            "quoted lists",
            format!("{}deep\n\nafter", "> - ".repeat(200)),
        ),
        ("bold", nest("*", "*")),
        ("superscript", nest("^a ", " b^")),
        ("bold HTML", nest("<b>", "</b>")),
        ("open bold HTML", nest("a <b>", "")),
        ("divs", nest("<div align=\"center\">", "</div>")),
        ("open divs", nest("<div>", "")),
        ("HTML lists", nest("<ul><li>", "")),
        ("HTML tables", nest("<table><tr><td>", "")),
        ("details", nest("<details>", "")),
        (
            "quoted definitions",
            format!("term\n\n: {}deep\n\nafter", "> ".repeat(2_000)),
        ),
        ("lists", format!("{}\n\ndeep\n\nafter", lists.join("\n"))),
        ("footnotes", footnotes(|next| format!("[^{next}]"))),
        (
            "footnotes that double",
            footnotes(|next| format!("[^{next}] [^{next}]")),
        ),
    ];
    let dir = tempfile::tempdir().expect("tempdir");
    let check = |shape: &str, body: &str| {
        let (text, warnings) = render_text(body, dir.path())
            .unwrap_or_else(|error| panic!("{shape} lost the document: {error:?}"));
        for word in ["deep", "after"] {
            assert!(text.contains(word), "{shape} lost {word:?}");
        }
        let flattened = warnings
            .iter()
            .filter(|warning| matches!(warning, SilkprintWarning::NestedTooDeeply));
        assert_eq!(flattened.count(), 1, "{shape}: {warnings:?}");
    };
    std::thread::scope(|scope| {
        for (shape, body) in &shapes {
            scope.spawn(|| check(shape, body));
        }
    });
}

/// Typst has limits of its own, and content that is nested just deeply enough
/// to keep its formatting must stay within them.
#[test]
fn nesting_up_to_the_limit_still_compiles() {
    let html = format!(
        "<div align=\"center\">{}<sub>x</sub>{}</div>",
        "<ul><li>".repeat(9),
        "</li></ul>".repeat(9)
    );
    let inline = format!("{}x{}", "**a *b ".repeat(12), " b* a**".repeat(12));
    let bottom = [
        "# Title `code`",
        "```rust\nfn main() {}\n```",
        "| a | b |\n|---|---|\n| `x` | **y** |",
        "$$\n1/(1/(1/(1/x)))\n$$",
        "text $1/(1/(1/(1/x)))$ note[^n]",
        "> [!TIP]\n> alert",
        "term\n\n: details",
        "![alt](missing.png)",
        &html,
        &inline,
    ];
    let dir = tempfile::tempdir().expect("tempdir");
    std::thread::scope(|scope| {
        for part in bottom {
            let dir = dir.path();
            scope.spawn(move || {
                // Sixteen is the deepest that quotes and lists go.
                for depth in [15, 16] {
                    for (first, rest) in [("> ", "> "), ("- ", "  "), ("1. ", "   ")] {
                        let part = part.replace('\n', &format!("\n{}", rest.repeat(depth)));
                        let body = format!("{}{part}\n\n[^n]: {part}\n", first.repeat(depth));
                        if let Err(error) = render_text(&body, dir) {
                            panic!("{depth} times {first:?} around {part:?}: {error:?}");
                        }
                    }
                }
            });
        }
    });
}

/// Marp, Slidev and most site generators have a `theme` of their own.
#[test]
fn a_theme_from_elsewhere_does_not_cost_the_document() {
    let project = tempfile::tempdir().expect("tempdir");
    let inside = project.path().join("inside");
    std::fs::create_dir(&inside).expect("mkdir");
    std::fs::write(project.path().join("secret.toml"), "[meta]\nname = \"s\"").expect("write");
    let code = "[page]\nbackground = \"#fff\\\") + read(\\\"/etc/passwd\"";
    std::fs::write(inside.join("code.toml"), code).expect("write");
    let comment = "[meta]\nextends = \"nord\"\n[footnotes]\ntext_size = \"9pt /*\"";
    std::fs::write(inside.join("comment.toml"), comment).expect("write");
    let margin = "[meta]\nextends = \"nord\"\n[page]\nmargin_top = \"banana\"";
    std::fs::write(inside.join("margin.toml"), margin).expect("write");
    let hugo = "name = \"Ananke\"\nlicense = \"MIT\"\n[author]\nname = \"budparr\"";
    std::fs::write(inside.join("theme.toml"), hugo).expect("write");
    for (theme, reason) in [
        ("gaia", "there is none by that name"),
        ("../secret.toml", "outside this project"),
        ("missing.toml", "no such file"),
        ("code.toml", "not something a theme can use"),
        ("comment.toml", "not something a theme can use"),
        ("margin.toml", "banana"),
        ("theme.toml", "color string has wrong length"),
    ] {
        let document = format!("---\ntheme: {theme}\n---\nstill here");
        let (text, warnings) = render_text(&document, &inside).expect(theme);
        assert!(text.contains("still here"), "{theme}: {text:?}");
        assert!(
            matches!(
                &warnings[..],
                [SilkprintWarning::ThemeUnavailable { message, .. }] if message.contains(reason)
            ),
            "{theme}: {warnings:?}"
        );
    }

    let mine = "[meta]\nextends = \"nord\"\n[links]\ncolor = \"#ffb3e0\"";
    std::fs::write(inside.join("mine.toml"), mine).expect("write");
    let (_, warnings) = render_text("---\ntheme: mine.toml\n---\nx", &inside).expect("mine");
    assert!(warnings.is_empty(), "{warnings:?}");
}
