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
    let home = std::env::var_os("HOME").map(PathBuf::from);
    resolve(link, base_dir, home.as_deref())
}

fn resolve(
    link: &str,
    base_dir: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, &'static str> {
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
    if target.starts_with(project_root(&base, home)) {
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
    // `base` is a real path, and some systems reach home through a symlink.
    let home = home.map(|home| home.canonicalize().unwrap_or_else(|_| home.to_path_buf()));
    base.ancestors()
        .take_while(|dir| home.as_ref().is_none_or(|home| !home.starts_with(dir)))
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

    /// A directory to call home, so that a repository around the temporary
    /// directory makes no difference.
    fn home() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("real path");
        (dir, path)
    }

    #[test]
    fn links_reach_the_repository_root_but_no_further() {
        let (_dir, home) = home();
        let repo = home.join("repo");
        let docs = repo.join("docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::write(repo.join("README.md"), "# hi").expect("write");
        std::fs::write(home.join("secret.md"), "no").expect("write");
        let resolve = |link| resolve(link, Some(&docs), Some(&home));

        assert_eq!(
            resolve("../README.md"),
            Err("outside this project"),
            "without a repository, the directory is the limit"
        );
        std::fs::create_dir(repo.join(".git")).expect("mkdir");
        assert!(resolve("../README.md").is_ok());
        assert_eq!(resolve("../../secret.md"), Err("outside this project"));
    }

    #[test]
    fn a_repository_at_home_does_not_open_up_everything() {
        let (_dir, home) = home();
        let docs = home.join("dev/project/docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::create_dir(home.join(".git")).expect("mkdir");
        assert_eq!(project_root(&docs, Some(&home)), docs);
        assert_eq!(project_root(&home, Some(&home)), home);
        std::fs::create_dir(home.join("dev/project/.git")).expect("mkdir");
        assert_eq!(project_root(&docs, Some(&home)), home.join("dev/project"));
    }

    #[cfg(unix)]
    #[test]
    fn a_home_behind_a_symlink_is_still_home() {
        let (_dir, root) = home();
        let docs = root.join("real/me/notes");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::create_dir(root.join("real/me/.git")).expect("mkdir");
        std::fs::write(root.join("real/me/secret.md"), "no").expect("write");
        std::os::unix::fs::symlink(root.join("real"), root.join("home")).expect("symlink");
        assert_eq!(
            resolve("../secret.md", Some(&docs), Some(&root.join("home/me"))),
            Err("outside this project")
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_leave_the_project() {
        let (_dir, home) = home();
        let docs = home.join("docs");
        std::fs::create_dir(&docs).expect("mkdir");
        std::fs::write(home.join("secret.md"), "no").expect("write");
        std::os::unix::fs::symlink(home.join("secret.md"), docs.join("link.md")).expect("symlink");
        assert!(resolve("link.md", Some(&docs), Some(&home)).is_err());
    }
}
