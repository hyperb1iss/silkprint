//! The finder: one fuzzy list for files, headings, commands, themes,
//! bookmarks, and project-wide search.

use std::path::{Path, PathBuf};

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::layout::Rect;

use crate::render::terminal::layout::sanitize;
use crate::render::terminal::model::{OutlineItem, Rgb};
use crate::render::terminal::palette::Palette;

use super::actions::{ACTIONS, Action, key_label};
use super::files::{Bookmark, Feed, Hit, find_files, grep, is_markdown_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Files,
    Headings,
    Commands,
    Themes,
    Bookmarks,
    Grep,
}

impl Kind {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Files => "open",
            Self::Headings => "headings",
            Self::Commands => "commands",
            Self::Themes => "theme",
            Self::Bookmarks => "bookmarks",
            Self::Grep => "search files",
        }
    }
}

/// What choosing an item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Choice {
    Open(PathBuf),
    OpenAt {
        path: PathBuf,
        line: usize,
    },
    /// An entry of the outline.
    Heading(usize),
    Page(usize),
    Run(Action),
    Theme(String),
}

#[derive(Debug, Clone)]
pub(super) struct Item {
    pub(super) label: String,
    /// Shown muted at the right edge.
    pub(super) detail: String,
    pub(super) indent: usize,
    /// Between equally good matches, lower comes first.
    rank: u8,
    /// Theme colors to show as swatches.
    pub(super) swatch: Vec<Rgb>,
    pub(super) choice: Choice,
}

impl Item {
    fn new(label: impl Into<String>, detail: impl Into<String>, choice: Choice) -> Self {
        Self {
            label: sanitize(&label.into()).into_owned(),
            detail: sanitize(&detail.into()).into_owned(),
            indent: 0,
            rank: 0,
            swatch: Vec::new(),
            choice,
        }
    }
}

/// An item that survived the query, and which of its characters matched.
#[derive(Debug, Clone)]
pub(super) struct Row {
    pub(super) item: usize,
    pub(super) matched: Vec<u32>,
}

enum Source {
    Fixed,
    Files(Feed<PathBuf>),
    Grep(Option<Feed<Hit>>),
}

pub(super) struct Finder {
    pub(super) kind: Kind,
    pub(super) query: String,
    pub(super) items: Vec<Item>,
    pub(super) rows: Vec<Row>,
    pub(super) selected: usize,
    /// First visible row, kept by the drawing code.
    pub(super) offset: usize,
    /// Where the rows were last drawn, for the mouse.
    pub(super) area: Rect,
    root: PathBuf,
    source: Source,
    matcher: Matcher,
}

impl Finder {
    fn new(kind: Kind, items: Vec<Item>, root: &Path, source: Source) -> Self {
        let config = if kind == Kind::Files {
            Config::DEFAULT.match_paths()
        } else {
            Config::DEFAULT
        };
        let mut finder = Self {
            kind,
            query: String::new(),
            items,
            rows: Vec::new(),
            selected: 0,
            offset: 0,
            area: Rect::default(),
            root: root.to_path_buf(),
            source,
            matcher: Matcher::new(config),
        };
        finder.filter();
        finder
    }

    pub(super) fn files(root: &Path) -> Self {
        Self::new(
            Kind::Files,
            Vec::new(),
            root,
            Source::Files(find_files(root)),
        )
    }

    pub(super) fn grep(root: &Path) -> Self {
        Self::new(Kind::Grep, Vec::new(), root, Source::Grep(None))
    }

    pub(super) fn headings(outline: &[OutlineItem], current: Option<usize>) -> Self {
        let top = outline.iter().map(|item| item.level).min().unwrap_or(1);
        let items = outline
            .iter()
            .enumerate()
            .map(|(idx, item)| Item {
                indent: usize::from(item.level - top) * 2,
                ..Item::new(&item.title, "", Choice::Heading(idx))
            })
            .collect();
        Self::headings_from(items, current)
    }

    /// The outline of a paged document, followed by its pages.
    pub(super) fn pages(outline: &[OutlineItem], count: usize, current: Option<usize>) -> Self {
        let mut finder = Self::headings(outline, current);
        let mut items = finder.items;
        for (item, entry) in items.iter_mut().zip(outline) {
            item.detail = format!("page {}", entry.block_index + 1);
        }
        items.extend((0..count).map(|page| Item {
            rank: 1,
            ..Item::new(format!("page {}", page + 1), "", Choice::Page(page))
        }));
        finder = Self::headings_from(items, current);
        finder
    }

    fn headings_from(items: Vec<Item>, current: Option<usize>) -> Self {
        let mut finder = Self::new(Kind::Headings, items, Path::new(""), Source::Fixed);
        finder.selected = current.unwrap_or(0);
        finder
    }

    pub(super) fn commands() -> Self {
        let items = ACTIONS
            .iter()
            .filter(|info| info.action != Action::Commands)
            .map(|info| {
                let keys: Vec<String> = info.keys.iter().map(|keys| key_label(keys)).collect();
                Item::new(info.label, keys.join("  "), Choice::Run(info.action))
            })
            .collect();
        Self::new(Kind::Commands, items, Path::new(""), Source::Fixed)
    }

    /// `themes` pairs each name with its palette.
    pub(super) fn themes(themes: &[(String, Palette)], current: Option<&str>) -> Self {
        let items = themes
            .iter()
            .map(|(name, p)| Item {
                swatch: vec![p.page, p.text, p.heading(1), p.heading(2), p.accent],
                ..Item::new(name, "", Choice::Theme(name.clone()))
            })
            .collect();
        let mut finder = Self::new(Kind::Themes, items, Path::new(""), Source::Fixed);
        finder.selected = themes
            .iter()
            .position(|(name, _)| Some(name.as_str()) == current)
            .unwrap_or(0);
        finder
    }

    pub(super) fn bookmarks(bookmarks: &[Bookmark]) -> Self {
        let items = bookmarks
            .iter()
            .map(|bookmark| {
                Item::new(
                    &bookmark.name,
                    bookmark.path.display().to_string(),
                    Choice::Open(bookmark.path.clone()),
                )
            })
            .collect();
        Self::new(Kind::Bookmarks, items, Path::new(""), Source::Fixed)
    }

    // ─── Query ───────────────────────────────────────────────────

    pub(super) fn set_query(&mut self, query: String) {
        self.query = query;
        self.selected = 0;
        self.offset = 0;
        if let Source::Grep(feed) = &mut self.source {
            self.items.clear();
            let query = self.query.trim();
            *feed = (query.chars().count() >= 2).then(|| grep(&self.root, query));
        }
        self.filter();
    }

    /// Take in results from a background search. Returns whether any came.
    pub(super) fn poll(&mut self) -> bool {
        let before = self.items.len();
        let root = &self.root;
        let relative = |path: &Path| {
            path.strip_prefix(root)
                .unwrap_or(path)
                .display()
                .to_string()
        };
        match &self.source {
            Source::Files(feed) => {
                let found = feed.results.try_iter();
                self.items.extend(found.map(|path| Item {
                    rank: u8::from(!is_markdown_path(&path)),
                    ..Item::new(relative(&path), "", Choice::Open(path))
                }));
            }
            Source::Grep(Some(feed)) => {
                self.items.extend(feed.results.try_iter().map(|hit| {
                    let detail = format!("{}:{}", relative(&hit.path), hit.line);
                    Item::new(
                        hit.text,
                        detail,
                        Choice::OpenAt {
                            path: hit.path,
                            line: hit.line,
                        },
                    )
                }));
            }
            Source::Grep(None) | Source::Fixed => {}
        }
        let changed = self.items.len() != before;
        if changed {
            self.filter();
        }
        changed
    }

    fn filter(&mut self) {
        let query = self.query.trim();
        if query.is_empty() || self.kind == Kind::Grep {
            let needle: Vec<char> = query.to_lowercase().chars().collect();
            self.rows = self
                .items
                .iter()
                .enumerate()
                .map(|(item, entry)| Row {
                    item,
                    matched: substring_at(&entry.label, &needle),
                })
                .collect();
            self.rows.sort_by_key(|row| self.items[row.item].rank);
        } else {
            let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
            let mut buffer = Vec::new();
            let mut scored: Vec<(u32, Row)> = Vec::new();
            for (item, entry) in self.items.iter().enumerate() {
                let mut matched = Vec::new();
                let label = Utf32Str::new(&entry.label, &mut buffer);
                if let Some(score) = pattern.indices(label, &mut self.matcher, &mut matched) {
                    matched.sort_unstable();
                    matched.dedup();
                    scored.push((score, Row { item, matched }));
                }
            }
            // Stable, so equal scores keep their original order.
            let items = &self.items;
            scored.sort_by_key(|(score, row)| (std::cmp::Reverse(*score), items[row.item].rank));
            self.rows = scored.into_iter().map(|(_, row)| row).collect();
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    // ─── Selection ───────────────────────────────────────────────

    pub(super) fn step(&mut self, by: isize) {
        let last = self.rows.len().saturating_sub(1);
        self.selected = match self.selected.checked_add_signed(by) {
            // One step past either end wraps; bigger jumps stop there.
            Some(next) if next > last && by == 1 => 0,
            Some(next) => next.min(last),
            None if by == -1 => last,
            None => 0,
        };
    }

    pub(super) fn select_row(&mut self, row: usize) -> bool {
        let exists = row < self.rows.len();
        if exists {
            self.selected = row;
        }
        exists
    }

    pub(super) fn choice(&self) -> Option<&Choice> {
        let row = self.rows.get(self.selected)?;
        Some(&self.items[row.item].choice)
    }
}

/// Character indices of the first case-insensitive occurrence of `needle`.
fn substring_at(label: &str, needle: &[char]) -> Vec<u32> {
    if needle.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = label
        .chars()
        .map(|ch| ch.to_lowercase().next().unwrap_or(ch))
        .collect();
    let Some(at) = chars.windows(needle.len()).position(|part| part == needle) else {
        return Vec::new();
    };
    (at..at + needle.len())
        .filter_map(|idx| u32::try_from(idx).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn labels(finder: &Finder) -> Vec<&str> {
        finder
            .rows
            .iter()
            .map(|row| finder.items[row.item].label.as_str())
            .collect()
    }

    fn drain(finder: &mut Finder, rows: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while finder.rows.len() < rows && Instant::now() < deadline {
            finder.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn typing_narrows_and_ranks() {
        let mut finder = Finder::commands();
        let all = finder.rows.len();
        finder.set_query("theme".to_string());
        assert_eq!(labels(&finder)[0], "theme");
        assert!(finder.rows.len() < all);
        assert_eq!(finder.choice(), Some(&Choice::Run(Action::Theme)));
        finder.set_query(String::new());
        assert_eq!(finder.rows.len(), all);
    }

    #[test]
    fn stepping_wraps_but_paging_stops_at_the_ends() {
        let mut finder = Finder::commands();
        let last = finder.rows.len() - 1;
        finder.step(-1);
        assert_eq!(finder.selected, last);
        finder.step(1);
        assert_eq!(finder.selected, 0);
        finder.step(10_000);
        assert_eq!(finder.selected, last);
        finder.step(-10_000);
        assert_eq!(finder.selected, 0);
    }

    #[test]
    fn an_empty_result_has_no_choice() {
        let mut finder = Finder::commands();
        finder.set_query("zzzzqqqq".to_string());
        assert!(finder.rows.is_empty());
        finder.step(1);
        assert_eq!(finder.choice(), None);
    }

    #[test]
    fn files_and_grep_stream_in() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("one.md"), "# One\n\nneedle here\n").expect("write");
        std::fs::write(dir.path().join("two.md"), "# Two\n").expect("write");

        let mut files = Finder::files(dir.path());
        drain(&mut files, 2);
        assert_eq!(labels(&files), ["one.md", "two.md"]);

        let mut grep = Finder::grep(dir.path());
        grep.set_query("needle".to_string());
        drain(&mut grep, 1);
        assert_eq!(grep.items[0].detail, "one.md:3");
        assert_eq!(grep.rows[0].matched, [0, 1, 2, 3, 4, 5]);
    }
}
