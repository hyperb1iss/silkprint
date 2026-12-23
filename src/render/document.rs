//! Whatever a person points the reader at, opened.

use std::path::Path;
use std::sync::Arc;

use super::pages::PagedDocument;
use super::source::{self, SourceDocument, SourceKind};
use crate::error::SilkprintError;

/// A document to read.
#[derive(Debug, Clone)]
pub enum Document {
    /// Text, in Markdown by now.
    Text(SourceDocument),
    /// A PDF.
    Pages(PagedDocument),
}

impl Document {
    /// Open a file. Only a PDF ever takes a password.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, SilkprintError> {
        let (name, bytes) = source::read(path)?;
        Self::from_bytes(name.as_deref(), bytes, password)
    }

    /// Open bytes that came from standard input or the network. `name` is a
    /// file name, if there is one.
    pub fn from_bytes(
        name: Option<&str>,
        bytes: impl Into<Arc<Vec<u8>>>,
        password: Option<&str>,
    ) -> Result<Self, SilkprintError> {
        let bytes = bytes.into();
        let kind = source::detect(Path::new(name.unwrap_or_default()), &bytes);
        if kind == SourceKind::Pdf {
            return PagedDocument::open(bytes, password).map(Self::Pages);
        }
        source::from_bytes(name, Arc::unwrap_or_clone(bytes)).map(Self::Text)
    }

    /// Markdown.
    pub fn markdown(body: impl Into<String>) -> Self {
        Self::Text(SourceDocument::markdown(body))
    }

    pub fn into_text(self) -> String {
        match self {
            Self::Text(document) => document.body,
            Self::Pages(_) => String::new(),
        }
    }

    /// The text there is without reading any pages.
    pub fn text(&self) -> &str {
        match self {
            Self::Text(document) => &document.body,
            Self::Pages(_) => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_decides_what_a_document_is() {
        let page = "<!doctype html><title>T</title><h1>Hi</h1>";
        for (name, bytes) in [("report.pdf", page), ("page.html", page)] {
            let document = Document::from_bytes(Some(name), page.as_bytes().to_vec(), None);
            let Ok(Document::Text(document)) = document else {
                panic!("{name} is a web page: {bytes}");
            };
            assert_eq!(document.kind, SourceKind::Html);
            assert!(document.body.contains("# Hi"), "{}", document.body);
        }
        let broken = Document::from_bytes(Some("notes.txt"), b"%PDF-1.7\n\0junk".to_vec(), None);
        assert!(matches!(broken, Err(SilkprintError::PdfDamaged { .. })));
    }

    #[test]
    fn a_picture_brings_itself_along() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("screen shot.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").expect("write image");

        let Ok(Document::Text(document)) = Document::open(&path, None) else {
            panic!("a picture opens as text around it");
        };
        assert_eq!(document.body, "![screen shot](asset:screen-shot.png)\n");
        assert_eq!(document.assets.len(), 1);
    }
}
