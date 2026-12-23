//! Where links lead, and which ones are safe to open.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::render::paths::resolve_in_project;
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

/// Resolve a relative link to an existing path inside the document's project.
pub(super) fn resolve_link(link: &str, base_dir: Option<&Path>) -> Result<PathBuf, &'static str> {
    if uri_scheme(link).is_some() {
        return Err("not a file");
    }
    if Path::new(link).is_absolute() {
        return Err("absolute path");
    }
    let base = base_dir.ok_or("document directory unavailable")?;
    resolve_in_project(Path::new(link), base)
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
    fn links_only_reach_files_of_the_project() {
        let root = tempfile::tempdir().expect("tempdir");
        let docs = root.path().join("repo/docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::create_dir(root.path().join("repo/.git")).expect("mkdir");
        std::fs::write(root.path().join("repo/README.md"), "# hi").expect("write");
        std::fs::write(root.path().join("secret.md"), "no").expect("write");

        let resolve = |link: &str| resolve_link(link, Some(&docs));
        assert!(resolve("../README.md").is_ok());
        assert_eq!(resolve("../../secret.md"), Err("outside this project"));
        assert!(resolve(&docs.join("../README.md").to_string_lossy()).is_err());
        assert!(resolve_link("README.md", None).is_err());
    }
}
