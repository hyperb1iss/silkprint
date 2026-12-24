//! Which files on disk a document may point at.

use std::path::{Path, PathBuf};

use super::remote::percent_decode;

/// Why [`resolve_in_project`] fails for a path that leads nowhere.
pub(crate) const NO_SUCH_FILE: &str = "no such file";

/// Resolve a path a document refers to, if it stays inside the document's
/// project.
///
/// Both sides are compared as real paths, so neither `..` nor a symlink can
/// step outside. An absolute path is fine as long as it lands inside. Links
/// write a space as `%20`, but a name with that in it goes first.
pub(crate) fn resolve_in_project(path: &Path, base_dir: &Path) -> Result<PathBuf, &'static str> {
    // The parent of a bare file name is empty, meaning the current directory.
    let base_dir = if base_dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        base_dir
    };
    let base = base_dir
        .canonicalize()
        .map_err(|_| "document directory unavailable")?;
    let decoded = percent_decode(&path.to_string_lossy());
    let target = [path, Path::new(&decoded)]
        .into_iter()
        .find_map(|path| base.join(path).canonicalize().ok())
        .ok_or(NO_SUCH_FILE)?;
    if target.starts_with(project_root(&base, std::env::home_dir().as_deref())) {
        Ok(target)
    } else {
        Err("outside this project")
    }
}

/// How far up a document may reach: the repository it lives in, or only its
/// own directory when it isn't in one. A repository at the home directory
/// (dotfiles, usually) doesn't count, because that would open up everything
/// the user owns.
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
    fn documents_reach_the_repository_root_but_no_further() {
        let outside = tempfile::tempdir().expect("tempdir");
        let repo = outside.path().join("repo");
        let docs = repo.join("docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::write(repo.join("logo.svg"), "").expect("write");
        std::fs::write(outside.path().join("secret.svg"), "").expect("write");
        let reach = |path: &Path| resolve_in_project(path, &docs);

        std::fs::create_dir(repo.join(".git")).expect("mkdir");
        assert!(reach(Path::new("../logo.svg")).is_ok());
        assert!(reach(&repo.join("logo.svg")).is_ok(), "absolute, inside");
        for secret in [
            PathBuf::from("../../secret.svg"),
            outside.path().join("secret.svg"),
        ] {
            assert_eq!(reach(&secret), Err("outside this project"), "{secret:?}");
        }
    }

    #[test]
    fn paths_may_be_written_as_in_a_link() {
        let root = tempfile::tempdir().expect("tempdir");
        let docs = root.path().join("docs");
        std::fs::create_dir(&docs).expect("mkdir");
        for name in [
            "docs/my file.md",
            "docs/50%25.md",
            "docs/50%.md",
            "secret.md",
        ] {
            std::fs::write(root.path().join(name), "").expect("write");
        }
        let name = |link: &str| {
            let path = resolve_in_project(Path::new(link), &docs)?;
            Ok(path.file_name().expect("a name").to_os_string())
        };
        assert_eq!(name("my%20file.md"), Ok("my file.md".into()));
        assert_eq!(name("50%25.md"), Ok("50%25.md".into()));
        assert_eq!(name("50%.md"), Ok("50%.md".into()));
        assert_eq!(name("%2E%2E%2Fsecret.md"), Err("outside this project"));
        assert_eq!(name("other%20file.md"), Err(NO_SUCH_FILE));
    }

    #[test]
    fn without_a_repository_the_directory_is_the_limit() {
        let home = tempfile::tempdir().expect("tempdir");
        let home = &home.path().canonicalize().expect("real path");
        let docs = home.join("notes/docs");
        std::fs::create_dir_all(&docs).expect("mkdir");
        assert_eq!(project_root(&docs, Some(home)), docs);
    }

    #[test]
    fn a_repository_at_home_does_not_open_up_everything() {
        let home = tempfile::tempdir().expect("tempdir");
        // On macOS, this is behind a symlink.
        let home = &home.path().canonicalize().expect("real path");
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
    fn a_home_behind_a_symlink_is_still_home() {
        let root = tempfile::tempdir().expect("tempdir");
        let root = root.path().canonicalize().expect("real path");
        let docs = root.join("real/me/notes");
        std::fs::create_dir_all(&docs).expect("mkdir");
        std::fs::create_dir(root.join("real/me/.git")).expect("mkdir");
        std::os::unix::fs::symlink(root.join("real"), root.join("home")).expect("symlink");
        assert_eq!(project_root(&docs, Some(&root.join("home/me"))), docs);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_leave_the_project() {
        let root = tempfile::tempdir().expect("tempdir");
        let docs = root.path().join("docs");
        std::fs::create_dir_all(docs.join(".git")).expect("mkdir");
        std::fs::write(root.path().join("secret.svg"), "").expect("write");
        std::os::unix::fs::symlink(root.path().join("secret.svg"), docs.join("link.svg"))
            .expect("symlink");
        assert_eq!(
            resolve_in_project(Path::new("link.svg"), &docs),
            Err("outside this project")
        );
    }
}
