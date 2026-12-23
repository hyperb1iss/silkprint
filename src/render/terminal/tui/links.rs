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

/// Resolve a relative link to an existing path inside the document's project.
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
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if target.starts_with(project_root(&base, home.as_deref())) {
        Ok(target)
    } else {
        Err("outside this project")
    }
}

/// How far up a document's links may reach: the repository it lives in, or
/// only its own directory when it isn't in one. A repository at the home
/// directory (dotfiles, usually) doesn't count, because that would open up
/// everything the user owns.
fn project_root<'a>(base: &'a Path, home: Option<&Path>) -> &'a Path {
    base.ancestors()
        .take_while(|dir| home.is_none_or(|home| !home.starts_with(dir)))
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(base)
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
    fn links_reach_the_repository_root_but_no_further() {
        let outside = tempfile::tempdir().expect("tempdir");
        let repo = outside.path().join("repo");
        let docs = repo.join("docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::write(repo.join("README.md"), "# hi").expect("write");
        std::fs::write(outside.path().join("secret.md"), "no").expect("write");

        assert_eq!(
            resolve_link("../README.md", Some(&docs)),
            Err("outside this project"),
            "without a repository, the directory is the limit"
        );
        std::fs::create_dir(repo.join(".git")).expect("mkdir");
        assert!(resolve_link("../README.md", Some(&docs)).is_ok());
        assert_eq!(
            resolve_link("../../secret.md", Some(&docs)),
            Err("outside this project")
        );
    }

    #[test]
    fn a_repository_at_home_does_not_open_up_everything() {
        let home = tempfile::tempdir().expect("tempdir");
        let home = home.path();
        let docs = home.join("dev/project/docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::create_dir(home.join(".git")).expect("mkdir");
        assert_eq!(project_root(&docs, Some(home)), docs);
        assert_eq!(project_root(home, Some(home)), home);
        std::fs::create_dir(home.join("dev/project/.git")).expect("mkdir");
        assert_eq!(project_root(&docs, Some(home)), home.join("dev/project"));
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
