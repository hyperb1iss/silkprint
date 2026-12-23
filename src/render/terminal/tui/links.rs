//! Where links lead, and which ones are safe to open.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::render::semantics::uri_scheme;

/// What to hand the system opener for `url`, or why not to.
pub(super) fn open_target(url: &str, base_dir: Option<&Path>) -> Result<OsString, &'static str> {
    if let Some(scheme) = uri_scheme(url) {
        let safe = ["http", "https", "mailto"];
        return if safe.iter().any(|known| scheme.eq_ignore_ascii_case(known)) {
            Ok(OsString::from(url))
        } else {
            Err("unsupported scheme")
        };
    }
    let file = url.split(['#', '?']).next().unwrap_or(url);
    resolve_link(file, base_dir).map(PathBuf::into_os_string)
}

/// Resolve a relative link to an existing path inside the document's directory.
pub(super) fn resolve_link(link: &str, base_dir: Option<&Path>) -> Result<PathBuf, &'static str> {
    if uri_scheme(link).is_some() {
        return Err("not a file");
    }
    if Path::new(link).is_absolute() {
        return Err("absolute path");
    }
    let base = base_dir
        .and_then(|base| base.canonicalize().ok())
        .ok_or("document directory unavailable")?;
    let target = base.join(link).canonicalize().map_err(|_| "no such file")?;
    if target.starts_with(&base) {
        Ok(target)
    } else {
        Err("outside this directory")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_links_open_and_other_schemes_do_not() {
        assert!(open_target("https://example.com", None).is_ok());
        assert!(open_target("mailto:a@example.com", None).is_ok());
        for bad in ["file:///etc/passwd", "javascript:alert(1)", "/etc/passwd"] {
            assert!(open_target(bad, None).is_err(), "{bad}");
        }
    }

    #[test]
    fn links_stay_inside_the_document_directory() {
        let outside = tempfile::tempdir().expect("tempdir");
        let docs = outside.path().join("docs");
        std::fs::create_dir(&docs).expect("mkdir");
        std::fs::write(docs.join("a.md"), "# hi").expect("write");
        std::fs::write(outside.path().join("secret.md"), "no").expect("write");
        assert!(resolve_link("a.md", Some(&docs)).is_ok());
        assert!(resolve_link("../secret.md", Some(&docs)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_leave_the_project() {
        let root = tempfile::tempdir().expect("tempdir");
        let docs = root.path().join("docs");
        std::fs::create_dir(&docs).expect("mkdir");
        std::fs::write(root.path().join("secret.md"), "no").expect("write");
        std::os::unix::fs::symlink(root.path().join("secret.md"), docs.join("link.md"))
            .expect("symlink");
        assert!(resolve_link("link.md", Some(&docs)).is_err());
    }
}
