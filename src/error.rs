// thiserror/miette derive macros generate code that triggers false-positive
// "value assigned is never read" warnings on Edition 2024.
#![allow(unused_assignments)]

use std::io;

/// Text from outside, safe to print: an escape sequence in the name of a file
/// could rewrite what is on the screen.
pub fn printable(text: impl std::fmt::Display) -> String {
    let text = text.to_string();
    text.chars().filter(|ch| !ch.is_control()).collect()
}

/// The same for a source that errors point into, where everything has to stay
/// in its place.
pub(crate) fn printable_source(text: &str) -> String {
    let is_harmful = |ch: &char| ch.is_control() && !matches!(ch, '\n' | '\t');
    text.chars()
        .flat_map(|ch| {
            let blanks = if is_harmful(&ch) { ch.len_utf8() } else { 0 };
            let kept = (blanks == 0).then_some(ch);
            std::iter::repeat_n(' ', blanks).chain(kept)
        })
        .collect()
}

/// All errors that can occur during `SilkPrint` operation.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[non_exhaustive]
pub enum SilkprintError {
    #[error("Failed to read input file: {path}")]
    #[diagnostic(help("Check that the file exists and is readable"))]
    InputRead {
        path: String,
        #[source]
        source: io::Error,
    },

    #[error("{name} is {what}, which silkprint can't read as a document")]
    #[diagnostic(code(silkprint::input::unsupported), help("{hint}"))]
    UnsupportedInput {
        name: String,
        /// The kind of file, with its article: "a ZIP archive".
        what: String,
        hint: String,
    },

    #[error("{name} is a PDF already")]
    #[diagnostic(
        code(silkprint::input::pdf),
        help("Open it in the reader, without the options for making a PDF.")
    )]
    AlreadyPdf { name: String },

    #[error("{name} can't be read as {format}")]
    #[diagnostic(code(silkprint::input::malformed), help("{message}"))]
    MalformedInput {
        name: String,
        /// The format it claims to be, with its article: "an EPUB book".
        format: &'static str,
        message: String,
    },

    #[error("Invalid front matter in document")]
    #[diagnostic(code(silkprint::frontmatter))]
    FrontMatter {
        #[source_code]
        src: miette::NamedSource<String>,
        #[label("parse error here")]
        span: miette::SourceSpan,
    },

    #[error("Theme '{name}' not found")]
    #[diagnostic(
        help("Did you mean: {suggestions}\nRun `silkprint --list-themes` for all options"),
        code(silkprint::theme::not_found)
    )]
    ThemeNotFound { name: String, suggestions: String },

    #[error("Invalid theme configuration")]
    #[diagnostic(code(silkprint::theme::invalid))]
    ThemeInvalid {
        #[source_code]
        src: miette::NamedSource<String>,
        #[label("{message}")]
        span: miette::SourceSpan,
        message: String,
    },

    #[error("Theme inheritance cycle detected: {chain}")]
    #[diagnostic(code(silkprint::theme::cycle))]
    ThemeCycle { chain: String },

    #[error("Theme inheritance depth exceeded (max 5): {chain}")]
    #[diagnostic(code(silkprint::theme::depth))]
    ThemeInheritanceDepth { chain: String },

    #[error("Broken links in {name}: {count}")]
    #[diagnostic(code(silkprint::links))]
    BrokenLinks { name: String, count: usize },

    #[error("Invalid paper size: {size}")]
    #[diagnostic(help("Valid sizes: a4, letter, a5, legal"))]
    InvalidPaperSize { size: String },

    #[error("Conflicting CLI options")]
    #[diagnostic(code(silkprint::cli::conflict))]
    ConflictingOptions { details: String },

    #[error("None of the fonts for '{role}' are available")]
    #[diagnostic(code(silkprint::font::exhausted))]
    FontExhausted { role: String, tried: Vec<String> },

    #[error("Typst couldn't make the PDF: {}", diagnostics.join(", "))]
    #[diagnostic(
        code(silkprint::render::typst),
        help(
            "If you're using a theme of your own, check its values. Otherwise this is likely a SilkPrint bug, please report it with your input file"
        )
    )]
    TypstCompilation { diagnostics: Vec<String> },

    #[error("Rendering failed")]
    #[diagnostic(code(silkprint::render), help("{hint}"))]
    RenderFailed { details: String, hint: String },

    #[error("Failed to fetch remote document: {url}")]
    #[diagnostic(code(silkprint::remote), help("{message}"))]
    RemoteFetch { url: String, message: String },

    #[error("This PDF is protected by a password")]
    #[diagnostic(
        code(silkprint::pdf::password_required),
        help("Open it in a terminal, and SilkPrint asks for the password")
    )]
    PdfPasswordRequired,

    #[error("The password does not open this PDF")]
    #[diagnostic(code(silkprint::pdf::password_incorrect))]
    PdfPasswordIncorrect,

    #[error("This PDF is damaged")]
    #[diagnostic(code(silkprint::pdf::damaged), help("{details}"))]
    PdfDamaged { details: String },

    #[error("This PDF uses an encryption scheme SilkPrint cannot read")]
    #[diagnostic(code(silkprint::pdf::encryption))]
    PdfEncryption,

    #[error("Cannot draw page {page}: {reason}")]
    #[diagnostic(code(silkprint::pdf::page))]
    PdfPage {
        /// Page number as people count, starting at 1.
        page: usize,
        reason: String,
    },

    #[error("Failed to write output: {path}")]
    OutputWrite {
        path: String,
        #[source]
        source: io::Error,
    },
}
