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
use std::io::Read;
use std::path::Path;

pub use detect::{Pace, SourceKind, by_name, detect, pace};
pub use language::syntax_set;

pub use super::assets::Assets;
use crate::error::SilkprintError;
use markup::{Block, to_markdown};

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
            // Every JSON string is a YAML string.
            if let Some(value) = value.as_ref().filter(|value| !value.is_empty())
                && let Ok(value) = serde_json::to_string(value)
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
        path: path.display().to_string(),
        source,
    };
    let mut file = File::open(path).map_err(unreadable)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(HEAD_BYTES)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    // Turn away a disk image or a film before reading gigabytes of it.
    let name = document_name(path);
    if let kind @ SourceKind::Unsupported(_) =
        detect(Path::new(name.as_deref().unwrap_or_default()), &bytes)
        && !detect::is_zip(&bytes)
    {
        return Err(unsupported(&display_name(name.as_deref()), &kind));
    }
    file.read_to_end(&mut bytes).map_err(unreadable)?;
    Ok((name, bytes))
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
            message,
        },
    )?;
    Ok(SourceDocument {
        kind,
        body: metadata.front_matter() + &body,
        title: metadata.title,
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
    name.unwrap_or("The input").to_string()
}

fn unsupported(name: &str, kind: &SourceKind) -> SilkprintError {
    let what = match kind {
        SourceKind::Unsupported(what) => *what,
        _ => "a PDF",
    };
    SilkprintError::UnsupportedInput {
        name: name.to_string(),
        what: what.to_string(),
        hint: detect::hint(what).to_string(),
    }
}
