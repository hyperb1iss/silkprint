//! Text-only access to [`super::source`] for the terminal reader, which finds
//! images on disk and has no place for a document's own.

use std::path::{Path, PathBuf};

use super::source::{self, SourceKind};
use crate::error::SilkprintError;

pub struct InputDocument {
    pub body: String,
    pub watch_path: Option<PathBuf>,
}

pub fn read_document_input(input_path: &Path) -> Result<InputDocument, SilkprintError> {
    let document = source::load(input_path)?;
    let body = match (document.kind, input_path.file_name()) {
        (SourceKind::Image, Some(name)) => {
            document.assets.urls().fold(document.body, |body, url| {
                body.replace(&url, &format!("<{}>", name.to_string_lossy()))
            })
        }
        _ => document.body,
    };
    Ok(InputDocument {
        body,
        watch_path: Some(input_path.to_path_buf()),
    })
}

/// Markdown for text already read from `path`.
pub fn markdown_body_for_path(path: &Path, body: String) -> String {
    let name = path.file_name().map(|name| name.to_string_lossy());
    match source::from_bytes(name.as_deref(), body.clone().into_bytes()) {
        Ok(document) => document.body,
        Err(_) => body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_files_are_referred_to_by_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("screen shot.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").expect("write image");

        let document = read_document_input(&path).expect("read document");

        assert_eq!(document.body, "![screen shot](<screen shot.png>)\n");
        assert_eq!(document.watch_path.as_deref(), Some(path.as_path()));
    }

    #[test]
    fn text_is_converted_by_the_name_it_came_from() {
        let convert = |name: &str, body: &str| markdown_body_for_path(Path::new(name), body.into());

        assert_eq!(convert("note.md", "# Title\n"), "# Title\n");
        assert_eq!(convert("a.csv", "x,y\n1,2\n"), "```csv\nx,y\n1,2\n```\n");
        assert_eq!(convert("a.rs", "fn a() {}\n"), "```rust\nfn a() {}\n```\n");
    }
}
