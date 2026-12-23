//! Works out what kind of document some bytes are.

use std::path::Path;

use super::archive::Archive;
use super::{language, text};

/// Formats a document can arrive in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceKind {
    Markdown,
    Html,
    Epub,
    Notebook,
    Docx,
    /// Comma, tab, semicolon, or pipe separated values.
    Csv,
    Json,
    /// Source code or configuration, with the token that names its language.
    Code(String),
    Image,
    Text,
    /// Recognised, but laid out in pages rather than converted to Markdown.
    Pdf,
    /// Binary content with no text to read, described with its article.
    Unsupported(&'static str),
}

impl SourceKind {
    /// Whether this is something written to be read, rather than source code
    /// or data that can be shown as well.
    pub fn is_document(&self) -> bool {
        !matches!(self, Self::Json | Self::Code(_) | Self::Unsupported(_))
    }

    /// Whether the document opens with its own title, so that a title page
    /// would show it twice.
    pub fn has_own_title(&self) -> bool {
        matches!(self, Self::Html | Self::Docx | Self::Notebook)
    }
}

/// How to read a document that comes bit by bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    /// What has come so far can be read already.
    Gradual,
    /// It makes no sense before all of it is there.
    Whole,
    /// There will be nothing to read.
    Never,
}

const ZIP: &str = "a ZIP archive";
const BINARY: &str = "a binary file";
const WORD_97: &str = "an old binary Office file";
const SPREADSHEET: &str = "a spreadsheet";
const SLIDES: &str = "a slide deck";
const OPEN_DOCUMENT: &str = "an OpenDocument file";
const RTF: &str = "an RTF file";
const POSTSCRIPT: &str = "a PostScript file";

/// Leading bytes that identify a format, with the offset they sit at.
const SIGNATURES: &[(usize, &[u8], SourceKind)] = &[
    (0, b"\x89PNG\r\n\x1a\n", SourceKind::Image),
    (0, b"\xff\xd8\xff", SourceKind::Image),
    (0, b"GIF8", SourceKind::Image),
    (8, b"WEBP", SourceKind::Image),
    (0, b"II*\0", SourceKind::Image),
    (0, b"MM\0*", SourceKind::Image),
    (0, b"\0\0\x01\0", SourceKind::Image),
    (4, b"ftypavif", SourceKind::Image),
    (4, b"ftypavis", SourceKind::Image),
    (4, b"ftyphei", SourceKind::Unsupported("a HEIC photo")),
    (4, b"ftypmif1", SourceKind::Unsupported("a HEIC photo")),
    (4, b"ftypM4A", SourceKind::Unsupported("an audio file")),
    (4, b"ftyp", SourceKind::Unsupported("a video")),
    (0, b"\x1a\x45\xdf\xa3", SourceKind::Unsupported("a video")),
    (8, b"AVI ", SourceKind::Unsupported("a video")),
    (8, b"WAVE", SourceKind::Unsupported("an audio file")),
    (0, b"ID3", SourceKind::Unsupported("an audio file")),
    (0, b"OggS", SourceKind::Unsupported("an audio file")),
    (0, b"fLaC", SourceKind::Unsupported("an audio file")),
    (0, b"\x1f\x8b", SourceKind::Unsupported("a gzip archive")),
    (0, b"BZh", SourceKind::Unsupported("a bzip2 archive")),
    (0, b"\xfd7zXZ\0", SourceKind::Unsupported("an xz archive")),
    (
        0,
        b"\x28\xb5\x2f\xfd",
        SourceKind::Unsupported("a zstd archive"),
    ),
    (
        0,
        b"7z\xbc\xaf\x27\x1c",
        SourceKind::Unsupported("a 7-Zip archive"),
    ),
    (0, b"Rar!\x1a\x07", SourceKind::Unsupported("a RAR archive")),
    (257, b"ustar", SourceKind::Unsupported("a tar archive")),
    (0, b"\x7fELF", SourceKind::Unsupported("a compiled program")),
    (
        0,
        b"\xcf\xfa\xed\xfe",
        SourceKind::Unsupported("a compiled program"),
    ),
    (
        0,
        b"\xca\xfe\xba\xbe",
        SourceKind::Unsupported("a compiled program"),
    ),
    (0, b"\0asm", SourceKind::Unsupported("a WebAssembly module")),
    (
        0,
        b"SQLite format 3\0",
        SourceKind::Unsupported("a SQLite database"),
    ),
    (0, b"wOFF", SourceKind::Unsupported("a font")),
    (0, b"wOF2", SourceKind::Unsupported("a font")),
    (0, b"OTTO\0", SourceKind::Unsupported("a font")),
    (0, b"\0\x01\0\0\0", SourceKind::Unsupported("a font")),
    (
        0,
        b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        SourceKind::Unsupported(WORD_97),
    ),
    (0, b"{\\rtf", SourceKind::Unsupported(RTF)),
    (60, b"BOOKMOBI", SourceKind::Unsupported("a Kindle book")),
    (0, b"%!PS", SourceKind::Unsupported(POSTSCRIPT)),
    (0, b"AT&TFORM", SourceKind::Unsupported("a DjVu scan")),
];

/// What to try instead of opening an unsupported file.
pub fn hint(what: &str) -> &'static str {
    match what {
        ZIP => "Unpack it and open one of the files inside.",
        WORD_97 => "Save it as .docx from Word or LibreOffice and open that.",
        SPREADSHEET => "Export the sheet as CSV and open that.",
        SLIDES => "Export it as a PDF or as Markdown.",
        OPEN_DOCUMENT | RTF => "Save it as .docx from LibreOffice and open that.",
        "a Kindle book" => "Convert it to EPUB, for example with Calibre.",
        "a PDF" => "PDF pages can't be converted to Markdown.",
        _ => {
            "Silkprint opens Markdown, HTML, EPUB, Word (.docx), Jupyter notebooks, CSV, JSON, source code, plain text, and images."
        }
    }
}

pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
}

/// How to go about a document that starts this way, and has no name.
pub fn pace(head: &[u8]) -> Pace {
    let head = &head[..head.len().min(8 * 1024)];
    match detect(Path::new(""), head) {
        SourceKind::Unsupported(_) if !is_zip(head) => Pace::Never,
        SourceKind::Markdown if !starts_like_json(&text::decode(head, None)) => Pace::Gradual,
        SourceKind::Code(_) => Pace::Gradual,
        _ => Pace::Whole,
    }
}

/// JSON, rather than Markdown that starts with a link.
fn starts_like_json(head: &str) -> bool {
    let head = head.trim_start();
    head.starts_with('{')
        || head.strip_prefix('[').is_some_and(|rest| {
            let next = rest.trim_start().chars().next();
            next.is_none_or(|ch| matches!(ch, '{' | '[' | '"' | '-' | ']') || ch.is_ascii_digit())
        })
}

/// Identify a document from its content, then its name.
///
/// Signatures are trusted over extensions, so a PNG named `.txt` is still an
/// image. For text the extension decides, because Markdown, code, and prose
/// overlap too much to guess between when there is a better clue. Passing only
/// the start of a file works for everything but ZIP-based formats, which then
/// rely on the name.
pub fn detect(path: &Path, bytes: &[u8]) -> SourceKind {
    if let Some(kind) = by_signature(path, bytes) {
        return kind;
    }
    if text::is_binary(bytes) {
        return SourceKind::Unsupported(BINARY);
    }
    let head = text::decode(&bytes[..bytes.len().min(8 * 1024)], None);
    let markup = markup_kind(&head);
    match by_name(path) {
        // Server pages are named after what produced them.
        Some(SourceKind::Code(_))
            if markup == Some(SourceKind::Html) && !head.contains("<?") && !head.contains("<%") =>
        {
            SourceKind::Html
        }
        Some(SourceKind::Code(lang)) if lang == "c" && language::is_cpp_header(path, &head) => {
            SourceKind::Code("c++".to_string())
        }
        // Markdeep, which turns its own Markdown into a page in the browser.
        Some(SourceKind::Html)
            if markup.is_none()
                && path
                    .file_stem()
                    .is_some_and(|stem| by_name(Path::new(stem)) == Some(SourceKind::Markdown)) =>
        {
            SourceKind::Markdown
        }
        // A picture or an archive by name whose content is plain text.
        Some(SourceKind::Image | SourceKind::Epub | SourceKind::Docx | SourceKind::Pdf) => {
            markup.unwrap_or(SourceKind::Text)
        }
        Some(SourceKind::Text) if looks_like_markdown(&head) => SourceKind::Markdown,
        Some(kind) => kind,
        None => by_text(&head, bytes, markup, path.as_os_str().is_empty()),
    }
}

fn by_signature(path: &Path, bytes: &[u8]) -> Option<SourceKind> {
    // PDF readers accept junk ahead of the header, and files rely on it.
    let head = &bytes[..bytes.len().min(1024)];
    if head.windows(5).any(|window| window == b"%PDF-")
        && (head.starts_with(b"%PDF-") || text::is_binary(bytes))
    {
        return Some(SourceKind::Pdf);
    }
    if is_zip(bytes) {
        return Some(zip_kind(path, bytes));
    }
    // Two letters prove little on their own.
    if bytes.starts_with(b"BM") && bytes.get(6..10) == Some(&[0; 4]) {
        return Some(SourceKind::Image);
    }
    if bytes.starts_with(b"MZ") && text::is_binary(bytes) {
        return Some(SourceKind::Unsupported("a compiled program"));
    }
    SIGNATURES
        .iter()
        .find(|(offset, magic, kind)| {
            let is_there = bytes
                .get(*offset..)
                .is_some_and(|rest| rest.starts_with(magic));
            // "# About WEBP images" has the letters in the right place too.
            let could_be_text = magic.iter().all(|byte| matches!(byte, b' '..=b'~'));
            let is_text = matches!(kind, SourceKind::Unsupported(RTF | POSTSCRIPT));
            is_there && (!could_be_text || is_text || text::is_binary(bytes))
        })
        .map(|(_, _, kind)| kind.clone())
}

fn zip_kind(path: &Path, bytes: &[u8]) -> SourceKind {
    // An EPUB starts with this entry, stored uncompressed.
    if bytes.get(30..58) == Some(b"mimetypeapplication/epub+zip") {
        return SourceKind::Epub;
    }
    if let Ok(archive) = Archive::open(bytes) {
        let has = |path| archive.contains(path);
        return if has("META-INF/container.xml") {
            SourceKind::Epub
        } else if has("word/document.xml") || has("word/document2.xml") {
            SourceKind::Docx
        } else if has("xl/workbook.xml") || has("xl/workbook.bin") {
            SourceKind::Unsupported(SPREADSHEET)
        } else if has("ppt/presentation.xml") {
            SourceKind::Unsupported(SLIDES)
        } else if has("META-INF/manifest.xml") && has("content.xml") {
            SourceKind::Unsupported(OPEN_DOCUMENT)
        } else {
            SourceKind::Unsupported(ZIP)
        };
    }
    match by_name(path) {
        Some(kind @ (SourceKind::Epub | SourceKind::Docx)) => kind,
        _ => SourceKind::Unsupported(ZIP),
    }
}

/// What a file's name says it is, or `None` when it says nothing.
///
/// Cheap enough to call on every entry of a folder.
pub fn by_name(path: &Path) -> Option<SourceKind> {
    let name = path.file_name()?.to_string_lossy();
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    Some(match ext.as_str() {
        "md" | "markdown" | "mdown" | "mkd" | "mkdn" | "mdwn" | "mdx" | "qmd" | "rmd" => {
            SourceKind::Markdown
        }
        "html" | "htm" | "xhtml" | "shtml" => SourceKind::Html,
        "epub" => SourceKind::Epub,
        "ipynb" => SourceKind::Notebook,
        "docx" | "docm" | "dotx" => SourceKind::Docx,
        "csv" | "tsv" | "tab" | "psv" => SourceKind::Csv,
        "json" | "geojson" | "webmanifest" | "har" | "jsonld" | "topojson" => SourceKind::Json,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif" | "ico" | "svg" | "tif"
        | "tiff" => SourceKind::Image,
        "pdf" => SourceKind::Pdf,
        "txt" | "text" | "srt" | "vtt" | "nfo" => {
            // `CMakeLists.txt` and `requirements.txt` are languages of their own.
            return Some(language::by_name(&name).map_or(SourceKind::Text, SourceKind::Code));
        }
        _ => SourceKind::Code(language::by_name(&name)?),
    })
}

/// Text whose name gave nothing away.
fn by_text(head: &str, bytes: &[u8], markup: Option<SourceKind>, unnamed: bool) -> SourceKind {
    if let Some(kind) = markup {
        return kind;
    }
    if head.trim_start().starts_with(['{', '[']) {
        let text = text::decode(bytes, None);
        if serde_json::from_str::<serde::de::IgnoredAny>(&text).is_ok() {
            return if text.contains("\"nbformat\"") && text.contains("\"cells\"") {
                SourceKind::Notebook
            } else {
                SourceKind::Json
            };
        }
    }
    if let Some(lang) = language::by_content(head) {
        return SourceKind::Code(lang);
    }
    // Piped input has always been read as Markdown.
    if unnamed || looks_like_markdown(head) {
        SourceKind::Markdown
    } else {
        SourceKind::Text
    }
}

/// HTML or SVG, judged by the first tag that isn't a prologue or a comment.
fn markup_kind(head: &str) -> Option<SourceKind> {
    let mut rest = head.trim_start();
    loop {
        let end = if rest.starts_with("<!--") {
            "-->"
        } else if rest.starts_with("<?xml") {
            "?>"
        } else {
            break;
        };
        rest = rest[rest.find(end)? + end.len()..].trim_start();
    }
    let start: String = rest.chars().take(15).collect::<String>().to_lowercase();
    if start.starts_with("<!doctype html") || start.starts_with("<html") {
        return Some(SourceKind::Html);
    }
    (start.starts_with("<svg") || start.starts_with("<!doctype svg")).then_some(SourceKind::Image)
}

/// Whether text uses enough different Markdown syntax to be meant as such.
fn looks_like_markdown(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim_end);
    let heading = |line: &str| {
        let level = line.bytes().take_while(|byte| *byte == b'#').count();
        (1..=6).contains(&level) && line[level..].starts_with(' ')
    };
    let table = |line: &str| line.starts_with('|') && line.contains("---");
    let evidence = [
        // A shell or config comment looks like a heading too, so ask for one
        // of any deeper level or a single one at the top.
        lines
            .clone()
            .find(|line| !line.is_empty())
            .is_some_and(heading)
            || lines
                .clone()
                .any(|line| line.starts_with("## ") && heading(line)),
        lines.clone().any(|line| line.starts_with("```")),
        lines.clone().any(|line| line.contains("](")),
        lines.clone().any(|line| line.contains("**")),
        lines.any(table),
    ];
    evidence.into_iter().filter(|found| *found).count() >= 2
}

#[cfg(test)]
mod tests {
    use super::super::archive::tests::zip_of;
    use super::*;

    fn kind(name: &str, bytes: &[u8]) -> SourceKind {
        detect(Path::new(name), bytes)
    }

    #[test]
    fn signatures_beat_extensions() {
        assert_eq!(kind("a.txt", b"\x89PNG\r\n\x1a\nrest"), SourceKind::Image);
        assert_eq!(kind("a.md", b"%PDF-1.7\n"), SourceKind::Pdf);
        assert_eq!(kind("a.pdf", b"\n\0junk%PDF-1.4\n"), SourceKind::Pdf);
        assert_eq!(
            kind("notes.md", b"\x7fELF\x02\x01\x01\0"),
            SourceKind::Unsupported("a compiled program")
        );
        assert_eq!(
            kind("data.csv", b"ab\0\x01\x02\x03"),
            SourceKind::Unsupported(BINARY)
        );
    }

    #[test]
    fn prose_about_a_format_is_not_that_format() {
        for text in [
            "# Sound WAVE basics\n",
            "# Using AVI files\n",
            "# About WEBP images\n",
            "The ftyp box in MP4\n",
            "ID3 is a decision tree algorithm.\n",
            "OggS pages\n",
            "GIF89a is a format.\n",
            "BZhang wrote this.\n",
        ] {
            assert_eq!(
                kind("a.md", text.as_bytes()),
                SourceKind::Markdown,
                "{text}"
            );
        }
        assert_eq!(
            kind("a.md", b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0"),
            SourceKind::Unsupported("an audio file")
        );
        assert_eq!(kind("a.txt", b"GIF89a\x01\0\x01\0"), SourceKind::Image);
    }

    #[test]
    fn markdeep_is_markdown_until_it_is_a_page() {
        let source = b"<meta charset=\"utf-8\">\n **Title**\n\n# One\n";
        assert_eq!(kind("a.md.html", source), SourceKind::Markdown);
        assert_eq!(kind("a.html", source), SourceKind::Html);
        assert_eq!(
            kind("a.md.html", b"<!DOCTYPE html><p>One"),
            SourceKind::Html
        );
    }

    #[test]
    fn only_text_can_be_read_as_it_comes() {
        for head in [
            "",
            "# Notes",
            "[a link](x.md) first",
            "[![badge](x)](y)",
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n",
        ] {
            assert_eq!(pace(head.as_bytes()), Pace::Gradual, "{head}");
        }
        for head in [
            "<!doctype html><p>a",
            "{\"a\": ",
            "[\n  {\"a\"",
            "[",
            "%PDF-1.7\n",
            "PK\u{3}\u{4}",
        ] {
            assert_eq!(pace(head.as_bytes()), Pace::Whole, "{head}");
        }
        assert_eq!(pace(b"\x7fELF\x02\x01\x01\0"), Pace::Never);
    }

    #[test]
    fn prose_about_binary_formats_stays_text() {
        assert_eq!(kind("a.md", b"MZ is a header"), SourceKind::Markdown);
        assert_eq!(kind("a.md", b"BMW makes cars"), SourceKind::Markdown);
        assert_eq!(kind("a.md", b"The %PDF-1.7 header"), SourceKind::Markdown);
    }

    #[test]
    fn zip_based_formats_are_told_apart_by_their_contents() {
        let docx = zip_of(&[("[Content_Types].xml", b""), ("word/document.xml", b"")]);
        let epub = zip_of(&[("META-INF/container.xml", b"")]);
        let xlsx = zip_of(&[("xl/workbook.xml", b"")]);
        let jar = zip_of(&[("a.class", b"")]);

        assert_eq!(kind("download", &docx), SourceKind::Docx);
        assert_eq!(kind("download.zip", &epub), SourceKind::Epub);
        assert_eq!(kind("b.epub", &epub[..20]), SourceKind::Epub);
        assert_eq!(kind("a.xlsx", &xlsx), SourceKind::Unsupported(SPREADSHEET));
        assert_eq!(kind("a.docx", &jar), SourceKind::Unsupported(ZIP));
    }

    #[test]
    fn names_decide_between_kinds_of_text() {
        for (name, expected) in [
            ("a.md", SourceKind::Markdown),
            ("a.HTML", SourceKind::Html),
            ("a.tsv", SourceKind::Csv),
            ("a.json", SourceKind::Json),
            ("package.json", SourceKind::Json),
            ("a.ipynb", SourceKind::Notebook),
            ("a.rs", SourceKind::Code("rust".to_string())),
            ("CMakeLists.txt", SourceKind::Code("cmake".to_string())),
            ("events.jsonl", SourceKind::Code("json".to_string())),
            ("notes.txt", SourceKind::Text),
            ("LICENSE", SourceKind::Text),
        ] {
            assert_eq!(kind(name, b"plain words"), expected, "{name}");
        }
    }

    #[test]
    fn unnamed_content_is_sniffed() {
        for (text, expected) in [
            ("# Title\n\nwords", SourceKind::Markdown),
            ("just words", SourceKind::Markdown),
            ("[link](x) starts a line", SourceKind::Markdown),
            ("  <!DOCTYPE html><p>x", SourceKind::Html),
            (
                "<?xml version=\"1.0\"?>\n<!-- c -->\n<html>",
                SourceKind::Html,
            ),
            ("<svg xmlns='x'/>", SourceKind::Image),
            ("{\"a\": [1, 2]}", SourceKind::Json),
            ("{\"cells\": [], \"nbformat\": 4}", SourceKind::Notebook),
            ("#!/bin/bash\necho", SourceKind::Code("bash".to_string())),
        ] {
            assert_eq!(kind("", text.as_bytes()), expected, "{text}");
        }
    }

    #[test]
    fn pages_named_after_server_scripts_are_html() {
        let page = b"<!doctype html><title>x</title>";

        assert_eq!(kind("index.php", page), SourceKind::Html);
        assert_eq!(
            kind("index.php", b"<!doctype html><?php echo 1 ?>"),
            SourceKind::Code("php".to_string())
        );
    }

    #[test]
    fn markdown_in_a_text_file_is_noticed() {
        let markdown = b"# Project\n\nSee [docs](https://example.com).\n";

        assert_eq!(kind("llms.txt", markdown), SourceKind::Markdown);
        assert_eq!(kind("README", markdown), SourceKind::Markdown);
        assert_eq!(
            kind("notes.txt", b"# just a comment\nx = 1\n"),
            SourceKind::Text
        );
    }

    #[test]
    fn headers_with_classes_are_cpp() {
        assert_eq!(
            kind("a.h", b"namespace x {\n}"),
            SourceKind::Code("c++".to_string())
        );
        assert_eq!(kind("a.h", b"int x;"), SourceKind::Code("c".to_string()));
    }
}
