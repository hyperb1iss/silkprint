//! Opens any supported document as Markdown plus the images it carries.
//!
//! Both renderers understand Markdown and nothing else. Every other format is
//! converted here, once, so a book or a notebook reads in the terminal and
//! typesets as a PDF without either renderer knowing where it came from.

mod archive;
mod article;
mod css;
mod detect;
mod docx;
mod epub;
mod html;
mod language;
pub mod markup;
mod mathml;
mod notebook;
mod omml;
mod table;
mod text;
mod xml;

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub use detect::{Pace, SourceKind, by_name, detect, pace};
pub use language::syntax_set;

pub use super::assets::Assets;
use crate::error::{SilkprintError, printable};
use markup::{Block, to_markdown};

/// Piped text past this is left in the pipe.
pub const MAX_STREAM: usize = 16 * 1024 * 1024;
/// The same for files that make no sense in part, such as PDFs.
pub const MAX_PIPED: usize = 512 * 1024 * 1024;

/// Bytes enough to recognise any format that is recognisable from its start.
const HEAD_BYTES: u64 = 16 * 1024;

/// A document ready for rendering.
#[derive(Debug, Clone)]
pub struct SourceDocument {
    pub kind: SourceKind,
    /// Markdown. Images the document carries appear as `asset:<key>` URLs.
    pub body: String,
    /// Title from the document's own metadata.
    pub title: Option<String>,
    /// Bytes behind the `asset:` URLs in `body`.
    pub assets: Assets,
}

impl SourceDocument {
    /// Markdown as it is.
    pub fn markdown(body: impl Into<String>) -> Self {
        Self {
            kind: SourceKind::Markdown,
            body: body.into(),
            title: None,
            assets: Assets::default(),
        }
    }
}

/// Why a file could not be converted, before its name is attached.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Malformed {
    format: &'static str,
    message: String,
}

/// What a converter hands back.
#[derive(Debug, Default)]
struct Converted {
    body: String,
    metadata: Metadata,
    assets: Assets,
}

/// What a document says about itself.
#[derive(Debug, Default)]
struct Metadata {
    title: Option<String>,
    author: Option<String>,
    date: Option<String>,
    lang: Option<String>,
}

impl Metadata {
    /// As front matter, where both renderers look for it.
    fn front_matter(&self) -> String {
        // Typst takes a bare language, not a region: `en`, not `en-GB`.
        let lang = self.lang.as_deref().and_then(|lang| {
            let lang = lang.split(['-', '_']).next().unwrap_or_default();
            let valid = matches!(lang.len(), 2 | 3) && lang.is_ascii();
            valid.then(|| lang.to_ascii_lowercase())
        });
        let mut out = String::new();
        for (name, value) in [
            ("title", &self.title),
            ("author", &self.author),
            ("date", &self.date),
            ("lang", &lang),
        ] {
            // Every JSON string is a YAML string, as long as it has no odd
            // control characters.
            if let Some(value) = value.as_ref().map(|value| one_line(value))
                && !value.is_empty()
                && let Ok(value) = serde_json::to_string(&value)
            {
                let _ = writeln!(out, "{name}: {value}");
            }
        }
        if out.is_empty() {
            return out;
        }
        format!("---\n{out}---\n\n")
    }
}

/// Metadata as text on one line. Old software wrote curly quotes and dashes in
/// the numbers that Windows has them at, where Unicode has control characters.
fn one_line(value: &str) -> String {
    let readable = |ch: char| match u32::from(ch) {
        code @ 0x80..=0x9f => {
            let byte = [u8::try_from(code).ok()?];
            let (text, _) = encoding_rs::WINDOWS_1252.decode_without_bom_handling(&byte);
            text.chars().next().filter(|ch| !ch.is_control())
        }
        0xfffe | 0xffff => None,
        _ if ch.is_whitespace() => Some(' '),
        _ => Some(ch).filter(|ch| !ch.is_control()),
    };
    let text: String = value.chars().filter_map(readable).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl From<String> for Converted {
    fn from(body: String) -> Self {
        Self {
            body,
            ..Self::default()
        }
    }
}

/// Open a file.
pub fn load(path: &Path) -> Result<SourceDocument, SilkprintError> {
    let (name, bytes) = read(path)?;
    from_bytes(name.as_deref(), bytes)
}

/// Read a file, unless its start says there is nothing to read in it. The name
/// is missing for a pipe such as `/dev/fd/63`.
pub fn read(path: &Path) -> Result<(Option<String>, Vec<u8>), SilkprintError> {
    let unreadable = |source| SilkprintError::InputRead {
        path: printable(path.display()),
        source,
    };
    let mut file = File::open(path).map_err(unreadable)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(HEAD_BYTES)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    let name = document_name(path);
    // Notes may well be empty. These can only be broken.
    if bytes.is_empty()
        && let Some(SourceKind::Pdf | SourceKind::Epub | SourceKind::Docx | SourceKind::Image) =
            by_name(Path::new(name.as_deref().unwrap_or_default()))
    {
        let error = io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "there is nothing in this file",
        );
        return Err(unreadable(error));
    }
    // Turn away a disk image or a film before reading gigabytes of it.
    if let kind @ SourceKind::Unsupported(_) =
        detect(Path::new(name.as_deref().unwrap_or_default()), &bytes)
        && !detect::is_zip(&bytes)
    {
        return Err(unsupported(&display_name(name.as_deref()), &kind));
    }
    if file.metadata().is_ok_and(|meta| meta.is_file()) {
        file.read_to_end(&mut bytes).map_err(unreadable)?;
    } else {
        bytes = read_pipe(io::Cursor::new(bytes).chain(file)).map_err(unreadable)?;
    }
    Ok((name, bytes))
}

/// Read what comes through a pipe. Some commands never stop writing, so text
/// ends at [`MAX_STREAM`], and a file has to fit in [`MAX_PIPED`].
pub fn read_pipe(mut pipe: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.by_ref().take(HEAD_BYTES).read_to_end(&mut bytes)?;
    let is_text = pace(&bytes) != Pace::Whole;
    let limit = if is_text { MAX_STREAM } else { MAX_PIPED };
    let left = u64::try_from(limit.saturating_sub(bytes.len())).unwrap_or(u64::MAX);
    pipe.by_ref().take(left).read_to_end(&mut bytes)?;
    if bytes.len() >= limit && pipe.read(&mut [0])? > 0 {
        let limit = limit / (1024 * 1024);
        if !is_text {
            let message = format!("this is over {limit} MB, too much for a pipe");
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, message));
        }
        tracing::warn!("this goes on, showing the first {limit} MB");
    }
    Ok(bytes)
}

/// Open bytes that came from standard input or the network.
///
/// `name` is a file name or URL path when there is one. Its extension decides
/// between formats the content alone can't tell apart.
pub fn from_bytes(name: Option<&str>, bytes: Vec<u8>) -> Result<SourceDocument, SilkprintError> {
    let path = Path::new(name.unwrap_or_default());
    let kind = detect(path, &bytes);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned());
    let converted = match &kind {
        SourceKind::Markdown => Ok(text::decode(&bytes, None).into()),
        SourceKind::Html => Ok(html::convert(&bytes)),
        SourceKind::Epub => epub::convert(&bytes),
        SourceKind::Docx => docx::convert(&bytes),
        SourceKind::Notebook => notebook::convert(&bytes),
        SourceKind::Csv => Ok(text::table(&bytes).into()),
        SourceKind::Json => Ok(text::json(&bytes).into()),
        SourceKind::Code(lang) => Ok(text::code(lang, &bytes).into()),
        SourceKind::Text => Ok(text::plain(&bytes).into()),
        SourceKind::Image => Ok(image(path, stem.as_deref(), bytes)),
        SourceKind::Pdf | SourceKind::Unsupported(_) => {
            return Err(unsupported(&display_name(name), &kind));
        }
    };
    let Converted {
        body,
        metadata,
        assets,
    } = converted.map_err(
        |Malformed { format, message }| SilkprintError::MalformedInput {
            name: display_name(name),
            format,
            message: printable(message),
        },
    )?;
    Ok(SourceDocument {
        kind,
        body: metadata.front_matter() + &body,
        title: metadata.title.as_deref().map(one_line),
        assets,
    })
}

/// A document that is just one picture.
fn image(path: &Path, stem: Option<&str>, bytes: Vec<u8>) -> Converted {
    let mut assets = Assets::default();
    let file_name = path
        .file_name()
        .map_or_else(|| "image".into(), |name| name.to_string_lossy());
    let src = assets.insert(&file_name, bytes);
    let alt = stem.unwrap_or("image").to_string();
    Converted {
        body: to_markdown(&[Block::Image { alt, src }]),
        assets,
        ..Converted::default()
    }
}

/// The name to judge a path by. Pipes such as `/dev/fd/63` have none.
fn document_name(path: &Path) -> Option<String> {
    if path.starts_with("/dev") || path.starts_with("/proc") {
        return None;
    }
    Some(path.file_name()?.to_string_lossy().into_owned())
}

fn display_name(name: Option<&str>) -> String {
    printable(name.unwrap_or("The input"))
}

fn unsupported(name: &str, kind: &SourceKind) -> SilkprintError {
    let SourceKind::Unsupported(what) = kind else {
        return SilkprintError::AlreadyPdf {
            name: name.to_string(),
        };
    };
    SilkprintError::UnsupportedInput {
        name: name.to_string(),
        what: what.to_string(),
        hint: detect::hint(what).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_pipe_that_never_ends_is_cut() {
        let text = read_pipe(io::repeat(b'y')).expect("text");
        assert_eq!(text.len(), MAX_STREAM);
        let short = read_pipe(io::Cursor::new(b"# Hi")).expect("text");
        assert_eq!(short, b"# Hi");
        let just = vec![b'y'; MAX_STREAM];
        assert_eq!(
            read_pipe(io::Cursor::new(&just)).expect("text").len(),
            MAX_STREAM
        );
        // A PDF is needed whole.
        let long = vec![b' '; MAX_STREAM];
        let pdf = read_pipe(b"%PDF-1.7\n".chain(io::Cursor::new(&long)));
        assert!(pdf.expect("a PDF").len() > MAX_STREAM);
    }

    #[test]
    fn odd_characters_in_metadata_do_not_break_the_front_matter() {
        let metadata = Metadata {
            title: Some("It\u{92}s \u{96} a\u{1b}[31m\ttest\u{85}\u{fffe}\u{7f}\n\"x\"".into()),
            ..Metadata::default()
        };
        assert_eq!(
            metadata.front_matter(),
            "---\ntitle: \"It\u{2019}s \u{2013} a[31m test\u{2026} \\\"x\\\"\"\n---\n\n"
        );
    }

    #[test]
    fn errors_name_files_without_their_escape_sequences() {
        let error = from_bytes(Some("\u{1b}]0;x\u{7}a.zip"), b"PK\x03\x04".to_vec())
            .expect_err("a ZIP archive");
        assert!(!error.to_string().contains(char::is_control), "{error:?}");
    }
}
