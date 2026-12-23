//! Reads files out of a ZIP held in memory.
//!
//! Nothing is ever written to disk, so an entry's name is only a key to look
//! up. The limits exist because a few kilobytes of ZIP can expand to
//! terabytes.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use zip::ZipArchive;

/// Entries a book or document can plausibly hold.
const MAX_ENTRIES: usize = 20_000;
/// Decompressed size allowed for one file.
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// Decompressed size allowed across every file read, whatever the size of the
/// archive.
const TOTAL_BYTES: std::ops::RangeInclusive<u64> = 32 * 1024 * 1024..=256 * 1024 * 1024;

pub struct Archive<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    /// Entry index by normalised, lowercase name.
    names: HashMap<String, usize>,
    remaining: u64,
}

impl<'a> Archive<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, String> {
        let zip = ZipArchive::new(Cursor::new(bytes))
            .map_err(|err| format!("The file is damaged or incomplete: {err}."))?;
        if zip.len() > MAX_ENTRIES {
            return Err(format!(
                "It holds {} files, and no real document has more than {MAX_ENTRIES}.",
                zip.len()
            ));
        }
        let mut names = HashMap::with_capacity(zip.len());
        for idx in 0..zip.len() {
            if let Some(Ok(name)) = zip.name_for_index(idx)
                && let Some(path) = resolve("", &name)
            {
                names.entry(path.to_lowercase()).or_insert(idx);
            }
        }
        // Text shrinks to a tenth at best. Pictures hardly shrink at all, and
        // a book can be full of them.
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let remaining = size
            .saturating_mul(100)
            .clamp(*TOTAL_BYTES.start(), *TOTAL_BYTES.end())
            .max(size.saturating_mul(2));
        Ok(Self {
            zip,
            names,
            remaining,
        })
    }

    pub fn contains(&self, path: &str) -> bool {
        self.names.contains_key(&path.to_lowercase())
    }

    /// The first file, by name, that ends in `extension`.
    pub fn find_extension(&self, extension: &str) -> Option<String> {
        let mut paths = self.names.keys().filter(|path| path.ends_with(extension));
        let first = paths.next()?;
        Some(paths.fold(first, |a, b| a.min(b)).clone())
    }

    /// Contents of the file at a path already passed through [`resolve`].
    ///
    /// `Ok(None)` means there is no such file.
    pub fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
        self.read_up_to(MAX_FILE_BYTES, path)
    }

    /// The same with a limit of its own, for files that get parsed.
    pub fn read_up_to(&mut self, limit: u64, path: &str) -> Result<Option<Vec<u8>>, String> {
        let Some(&idx) = self.names.get(&path.to_lowercase()) else {
            return Ok(None);
        };
        let entry = self
            .zip
            .by_index(idx)
            .map_err(|err| format!("Reading {path} failed: {err}."))?;
        // The declared size is only a claim, so the limit is enforced on the
        // bytes that actually come out.
        let limit = limit.min(self.remaining);
        let mut bytes = Vec::new();
        entry
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("Reading {path} failed: {err}."))?;
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if size > limit {
            return Err(format!(
                "{path} expands to far more data than a document needs."
            ));
        }
        self.remaining -= size;
        Ok(Some(bytes))
    }
}

/// Resolve `reference` against the folder `base`, both `/`-separated.
///
/// `None` when it climbs out of the archive or names nothing.
pub fn resolve(base: &str, reference: &str) -> Option<String> {
    let reference = reference.replace('\\', "/");
    let mut parts: Vec<&str> = if reference.starts_with('/') {
        Vec::new()
    } else {
        base.split('/').filter(|part| !part.is_empty()).collect()
    };
    for part in reference.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The folder part of a path, empty at the top level.
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    /// Build a ZIP from name and content pairs.
    pub fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("start entry");
            writer.write_all(content).expect("write entry");
        }
        writer.finish().expect("finish zip").into_inner()
    }

    #[test]
    fn files_are_found_by_normalised_name() {
        let bytes = zip_of(&[("OPS/./Text\\one.xhtml", b"one")]);
        let mut archive = Archive::open(&bytes).expect("open");

        assert!(archive.contains("ops/text/one.xhtml"));
        assert_eq!(
            archive.read("OPS/Text/one.xhtml").expect("read").as_deref(),
            Some(&b"one"[..])
        );
        assert_eq!(archive.read("missing").expect("read"), None);
    }

    #[test]
    fn references_cannot_leave_the_archive() {
        assert_eq!(
            resolve("OPS/Text", "../img/a.png").as_deref(),
            Some("OPS/img/a.png")
        );
        assert_eq!(resolve("OPS", "/word/a.xml").as_deref(), Some("word/a.xml"));
        assert_eq!(resolve("OPS", "../../etc/passwd"), None);
        assert_eq!(resolve("", ".."), None);
        assert_eq!(resolve("", ""), None);
    }

    #[test]
    fn a_bomb_is_refused_without_expanding_it() {
        let zeros = vec![0_u8; 1024 * 1024];
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("bomb", SimpleFileOptions::default())
            .expect("start entry");
        for _ in 0..130 {
            writer.write_all(&zeros).expect("write entry");
        }
        let bytes = writer.finish().expect("finish zip").into_inner();
        assert!(bytes.len() < 1024 * 1024);

        let mut archive = Archive::open(&bytes).expect("open");
        let err = archive.read("bomb").expect_err("too large");

        assert!(err.contains("expands"), "{err}");
    }

    #[test]
    fn truncated_archives_report_an_error() {
        let bytes = zip_of(&[("a", b"content")]);

        assert!(Archive::open(&bytes[..bytes.len() / 2]).is_err());
        assert!(Archive::open(b"PK\x03\x04").is_err());
    }
}
