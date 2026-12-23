//! Finding documents on disk: directory listings, project-wide file lists, and
//! text search across files.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use ignore::WalkBuilder;

use crate::render::source::{self, SourceKind};

/// Files past this size are not searched.
const MAX_GREP_BYTES: u64 = 4 * 1024 * 1024;
/// Plenty to pick from; past this the query needs narrowing, not more rows.
const MAX_HITS: usize = 1000;
const MAX_FILES: usize = 20_000;

/// One row of the file sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) is_dir: bool,
}

/// The readable contents of `root`, directories first, with its parent on top.
pub(super) fn list_dir(root: &Path) -> Vec<Entry> {
    let mut entries: Vec<Entry> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_string_lossy().into_owned();
            // Follow symlinks: a linked directory should open like one.
            let is_dir = path.is_dir();
            let show = !name.starts_with('.') && (is_dir || is_document(&path));
            show.then_some(Entry { path, name, is_dir })
        })
        .collect();
    entries.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase()));
    if let Some(parent) = root.parent() {
        entries.insert(
            0,
            Entry {
                path: parent.to_path_buf(),
                name: "..".to_string(),
                is_dir: true,
            },
        );
    }
    entries
}

/// Whether a file belongs in a list of things to read, by its name.
fn is_document(path: &Path) -> bool {
    source::by_name(path).is_some_and(|kind| kind.is_document())
}

/// Whether the reader can show a file, by its content if the name doesn't say.
pub(super) fn can_open(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    if source::by_name(path).is_some() {
        return true;
    }
    let mut head = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(8 * 1024).read_to_end(&mut head))
        .is_ok();
    read && !matches!(source::detect(path, &head), SourceKind::Unsupported(_))
}

pub(super) fn is_markdown(path: &Path) -> bool {
    source::by_name(path) == Some(SourceKind::Markdown)
}

/// A background job streaming results; dropping it stops the job.
pub(super) struct Feed<T> {
    pub(super) results: Receiver<T>,
    stop: Arc<AtomicBool>,
}

impl<T> Drop for Feed<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(super) fn feed<T: Send + 'static>(
    job: impl FnOnce(&Sender<T>, &AtomicBool) + Send + 'static,
) -> Feed<T> {
    let (tx, results) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let _ = std::thread::Builder::new()
        .name("silkprint-files".to_string())
        .spawn(move || job(&tx, &flag));
    Feed { results, stop }
}

/// Readable files under `root`, honoring `.gitignore`.
fn walk(root: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    WalkBuilder::new(root)
        .require_git(false)
        .sort_by_file_path(Path::cmp)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(ignore::DirEntry::into_path)
}

pub(super) fn find_files(root: &Path) -> Feed<PathBuf> {
    let root = root.to_path_buf();
    feed(move |tx, stop| {
        for path in walk(&root).filter(|path| is_document(path)).take(MAX_FILES) {
            if stop.load(Ordering::Relaxed) || tx.send(path).is_err() {
                return;
            }
        }
    })
}

/// A line that matched a project-wide search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hit {
    pub(super) path: PathBuf,
    /// 1-based.
    pub(super) line: usize,
    pub(super) text: String,
}

/// Search every markdown file under `root`, ignoring case unless the query has
/// an uppercase letter.
pub(super) fn grep(root: &Path, query: &str) -> Feed<Hit> {
    let root = root.to_path_buf();
    let exact = query.chars().any(char::is_uppercase);
    let needle = query.to_string();
    feed(move |tx, stop| {
        let mut sent = 0;
        for path in walk(&root).filter(|path| is_markdown(path)) {
            let small = path
                .metadata()
                .is_ok_and(|meta| meta.len() <= MAX_GREP_BYTES);
            let Some(body) = small.then(|| std::fs::read_to_string(&path).ok()).flatten() else {
                continue;
            };
            for (idx, line) in body.lines().enumerate() {
                if stop.load(Ordering::Relaxed) || sent >= MAX_HITS {
                    return;
                }
                let found = if exact {
                    line.contains(&needle)
                } else {
                    line.to_lowercase().contains(&needle)
                };
                if found {
                    let hit = Hit {
                        path: path.clone(),
                        line: idx + 1,
                        text: line.trim().to_string(),
                    };
                    if tx.send(hit).is_err() {
                        return;
                    }
                    sent += 1;
                }
            }
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Bookmark {
    pub(super) name: String,
    pub(super) path: PathBuf,
}

pub(super) fn bookmarks_from_config(config: &BTreeMap<String, String>) -> Vec<Bookmark> {
    config
        .iter()
        .map(|(name, path)| (name.trim(), path.trim()))
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .map(|(name, path)| Bookmark {
            name: name.to_string(),
            path: expand_home(path),
        })
        .collect()
}

fn expand_home(path: &str) -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    match path.strip_prefix('~') {
        Some("") => home(),
        Some(rest) => rest
            .strip_prefix('/')
            .and_then(|rest| Some(home()?.join(rest))),
        None => None,
    }
    .unwrap_or_else(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, body) in [
            ("b.md", "alpha\nBeta gamma\n"),
            ("a.txt.bin", "nope"),
            ("docs/deep.md", "beta again\n"),
            ("build/out.md", "beta ignored\n"),
            (".hidden/x.md", "beta hidden\n"),
            (".gitignore", "build/\n"),
        ] {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, body).expect("write");
        }
        dir
    }

    #[test]
    fn listings_put_the_parent_then_directories_first() {
        let dir = tree();
        let names: Vec<String> = list_dir(dir.path()).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["..", "build", "docs", "b.md"]);
    }

    #[test]
    fn project_files_respect_gitignore() {
        let dir = tree();
        let files: Vec<PathBuf> = find_files(dir.path()).results.iter().collect();
        assert_eq!(
            files,
            [dir.path().join("b.md"), dir.path().join("docs/deep.md")]
        );
    }

    #[test]
    fn grep_is_smart_case_and_reports_lines() {
        let dir = tree();
        let hits: Vec<Hit> = grep(dir.path(), "beta").results.iter().collect();
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].line, hits[0].text.as_str()), (2, "Beta gamma"));
        let exact: Vec<Hit> = grep(dir.path(), "Beta").results.iter().collect();
        assert_eq!(exact.len(), 1);
    }

    #[test]
    fn bookmarks_expand_home() {
        let config = BTreeMap::from([
            ("notes".to_string(), "~/notes".to_string()),
            (String::new(), "/tmp".to_string()),
        ]);
        let bookmarks = bookmarks_from_config(&config);
        assert_eq!(bookmarks.len(), 1);
        assert!(bookmarks[0].path.is_absolute());
        assert!(bookmarks[0].path.ends_with("notes"));
    }
}
