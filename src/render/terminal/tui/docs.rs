//! Opening documents and moving between them: tabs, history, links, live
//! reload, streaming input, and the saved session.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use url::Url;

use crate::render::input::read_document_input;
use crate::render::origin::{DocumentOrigin, is_markdown_url, local_base_dir, same_remote_origin};
use crate::render::remote::{RemoteInput, fetch_remote_document};
use crate::render::terminal::config::{ReaderSession, SavedPosition};
use crate::render::terminal::layout::sanitize;
use crate::render::terminal::model::LinkTarget;

use super::files::{is_markdown_path, is_readable, list_dir};
use super::finder::Finder;
use super::links::{open_target, resolve_link};
use super::tab::{Jump, Opened, Position, TabState, View, Visit};
use super::text::truncate_plain;
use super::{App, Clicks, FileList, Side};

/// Documents whose reading position is remembered.
const MAX_POSITIONS: usize = 200;

/// The document to show for a directory: its README, else its index.
pub(super) fn landing_document(dir: &Path) -> Option<PathBuf> {
    let files: Vec<PathBuf> = list_dir(dir)
        .into_iter()
        .filter(|entry| !entry.is_dir && is_markdown_path(&entry.path))
        .map(|entry| entry.path)
        .collect();
    ["readme", "index"].iter().find_map(|wanted| {
        files
            .iter()
            .find(|path| {
                path.file_stem()
                    .is_some_and(|stem| stem.eq_ignore_ascii_case(wanted))
            })
            .cloned()
    })
}

/// Read a local document. The error is ready to show.
pub(super) fn read_local(path: &Path) -> Result<Opened, String> {
    let path = absolute(path);
    let document = read_document_input(&path).map_err(|_| {
        let name = path.file_name().unwrap_or(path.as_os_str());
        format!("can't open {}", name.to_string_lossy())
    })?;
    Ok(Opened {
        body: document.body,
        origin: Some(DocumentOrigin::local(path.clone())),
        base_dir: local_base_dir(&path),
        path: Some(path),
    })
}

/// Paths are kept absolute so a saved session means the same thing no matter
/// where the reader starts next time.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn same_file(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| absolute(path));
    real(a) == real(b)
}

/// A remote document on its way.
pub(super) struct Fetch {
    result: Receiver<Result<Opened, String>>,
    then: Arrival,
}

/// What to do with a document once it's here.
pub(super) enum Arrival {
    /// Following a link: remember where we came from.
    Follow(Option<Jump>),
    /// Going back or forward: history is already settled.
    Return(Position),
}

fn fetch(url: Url, then: Arrival) -> Fetch {
    let (tx, result) = channel();
    let _ = std::thread::Builder::new()
        .name("silkprint-fetch".to_string())
        .spawn(move || {
            let label = truncate_plain(&sanitize(url.as_str()), 60);
            let opened = fetch_remote_document(&RemoteInput::Url(url))
                .map(|remote| Opened {
                    body: remote.body,
                    origin: Some(remote.origin),
                    path: None,
                    base_dir: None,
                })
                .map_err(|_| format!("can't fetch {label}"));
            let _ = tx.send(opened);
        });
    Fetch { result, then }
}

/// A document still arriving on standard input.
pub(super) struct Stream {
    chunks: Receiver<Vec<u8>>,
    /// Bytes so far. Decoded as a whole, since a chunk can end mid-character.
    received: Vec<u8>,
}

impl Stream {
    pub(super) fn stdin() -> Self {
        let (tx, chunks) = channel();
        let _ = std::thread::Builder::new()
            .name("silkprint-stdin".to_string())
            .spawn(move || {
                let mut stdin = std::io::stdin().lock();
                let mut buffer = [0; 16 * 1024];
                while let Ok(read) = stdin.read(&mut buffer) {
                    if read == 0 || tx.send(buffer[..read].to_vec()).is_err() {
                        break;
                    }
                }
            });
        Self {
            chunks,
            received: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn of(chunks: Receiver<Vec<u8>>) -> Self {
        Self {
            chunks,
            received: Vec::new(),
        }
    }
}

/// Watches the directories of every open file. Directories, because editors
/// that save by renaming a new file into place would escape a file watch.
#[derive(Default)]
pub(super) struct Watch {
    watcher: Option<(RecommendedWatcher, Receiver<PathBuf>)>,
    dirs: Vec<PathBuf>,
}

impl Watch {
    fn add(&mut self, path: &Path) {
        let Some(dir) = path.parent() else { return };
        if self.dirs.iter().any(|seen| seen == dir) {
            return;
        }
        if self.watcher.is_none() {
            let (tx, rx) = channel();
            self.watcher =
                notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                    let Ok(event) = event else { return };
                    if !event.kind.is_access() {
                        for path in event.paths {
                            let _ = tx.send(path);
                        }
                    }
                })
                .ok()
                .map(|watcher| (watcher, rx));
        }
        if let Some((watcher, _)) = &mut self.watcher
            && watcher.watch(dir, RecursiveMode::NonRecursive).is_ok()
        {
            self.dirs.push(dir.to_path_buf());
        }
    }

    fn changed(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self
            .watcher
            .iter()
            .flat_map(|(_, rx)| rx.try_iter())
            .collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }
}

impl App {
    // ─── Tabs ────────────────────────────────────────────────────

    /// Show a file in its own tab, or switch to the tab that has it.
    pub(super) fn open_file(&mut self, path: &Path, jump: Option<Jump>) -> bool {
        self.remember_position();
        let open = self.tabs.iter().position(|tab| {
            tab.path
                .as_deref()
                .is_some_and(|other| same_file(other, path))
        });
        if let Some(idx) = open {
            self.active = idx;
        } else {
            let opened = match read_local(path) {
                Ok(opened) => opened,
                Err(message) => {
                    self.complain(message);
                    return false;
                }
            };
            self.tabs.push(TabState::new(opened));
            self.active = self.tabs.len() - 1;
            self.recall_position();
            self.watch_tabs();
        }
        if let Some(jump) = jump {
            self.tab_mut().jump = Some(jump);
            self.tab_mut().invalidate();
        }
        self.entered_document();
        true
    }

    /// Reset what belonged to the document we just left.
    fn entered_document(&mut self) {
        self.fresh = true;
        self.glide = None;
        self.selection = None;
        self.hover = None;
        self.clicks = Clicks::default();
        self.side_focused = false;
        self.outline_offset = 0;
    }

    pub(super) fn switch_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() && idx != self.active {
            self.active = idx;
            self.entered_document();
        }
    }

    pub(super) fn step_tab(&mut self, forward: bool) {
        let len = self.tabs.len();
        let step = if forward { 1 } else { len - 1 };
        self.switch_tab((self.active + step) % len);
    }

    pub(super) fn close_tab(&mut self) {
        if self.tabs.len() == 1 {
            self.say("last tab, press q to quit");
            return;
        }
        self.remember_position();
        self.tabs.remove(self.active);
        self.active = self.active.min(self.tabs.len() - 1);
        self.entered_document();
    }

    // ─── Links and history ───────────────────────────────────────

    pub(super) fn follow(&mut self, target: &LinkTarget) {
        match target {
            LinkTarget::Anchor(anchor) => self.follow_anchor(anchor),
            LinkTarget::Url(url) => {
                if let Some((path, jump)) = self.local_target(url) {
                    match read_local(&path) {
                        Ok(opened) => self.visit(opened, jump),
                        Err(message) => self.complain(message),
                    }
                } else if let Some((url, jump)) = self.remote_target(url) {
                    self.say(format!("fetching {}", truncate_plain(url.as_str(), 60)));
                    self.fetch = Some(fetch(url, Arrival::Follow(jump)));
                } else {
                    self.open_externally(url);
                }
            }
        }
    }

    fn follow_anchor(&mut self, anchor: &str) {
        let here = self.here();
        let jump = Jump::Anchor(anchor.to_string());
        if self.move_with(|tab| tab.jump_to(&jump)) {
            self.tab_mut().back.push(here);
            self.tab_mut().forward.clear();
        } else {
            self.complain(format!("nothing here called #{anchor}"));
        }
    }

    /// A link to a file the reader can show, with where to land in it.
    pub(super) fn local_target(&self, url: &str) -> Option<(PathBuf, Option<Jump>)> {
        let (file, anchor) = match url.split_once('#') {
            Some((file, anchor)) if !file.is_empty() => (file, Some(anchor)),
            _ => (url, None),
        };
        let path = resolve_link(file, self.tab().base_dir.as_deref()).ok()?;
        let jump = anchor.map(|anchor| Jump::Anchor(anchor.to_string()));
        (path.is_file() && is_readable(&path)).then_some((path, jump))
    }

    /// A link from a remote document to markdown on the same host.
    pub(super) fn remote_target(&self, url: &str) -> Option<(Url, Option<Jump>)> {
        let base = self.tab().origin.as_ref()?.remote_url()?;
        let mut target = Url::parse(url).or_else(|_| base.join(url)).ok()?;
        if !same_remote_origin(base, &target) || !is_markdown_url(&target) {
            return None;
        }
        let jump = target.fragment().map(|a| Jump::Anchor(a.to_string()));
        target.set_fragment(None);
        Some((target, jump))
    }

    fn open_externally(&mut self, url: &str) {
        let label = truncate_plain(&sanitize(url), 60);
        match open_target(url, self.tab().base_dir.as_deref()) {
            Ok(target) => match open::that_detached(&target) {
                Ok(()) => self.say(format!("opened {label}")),
                Err(_) => self.complain(format!("nothing here opens {label}")),
            },
            Err(reason) => self.complain(format!("not opening {label}: {reason}")),
        }
    }

    fn here(&self) -> Visit {
        let tab = self.tab();
        Visit {
            origin: tab.origin.clone(),
            body: tab.origin.is_none().then(|| tab.source.clone()),
            base_dir: tab.base_dir.clone(),
            position: tab.position(),
        }
    }

    /// Show another document in this tab, leaving a way back.
    fn visit(&mut self, opened: Opened, jump: Option<Jump>) {
        self.remember_position();
        let here = self.here();
        let tab = self.tab_mut();
        tab.back.push(here);
        tab.forward.clear();
        tab.show(opened);
        tab.jump = jump;
        self.watch_tabs();
        self.entered_document();
    }

    pub(super) fn travel(&mut self, back: bool) {
        let here = self.here();
        let tab = self.tab_mut();
        let (from, to) = if back {
            (&mut tab.back, &mut tab.forward)
        } else {
            (&mut tab.forward, &mut tab.back)
        };
        let Some(visit) = from.pop() else {
            self.say(if back {
                "nothing to go back to"
            } else {
                "nothing ahead"
            });
            return;
        };
        to.push(here);
        if self.tab().origin == visit.origin {
            self.move_with(|tab| tab.go_to(visit.position));
            return;
        }
        match visit.origin {
            None => {
                let opened = Opened {
                    body: visit.body.unwrap_or_default(),
                    origin: None,
                    path: None,
                    base_dir: visit.base_dir,
                };
                self.arrive(opened, visit.position);
            }
            Some(DocumentOrigin::Local(path)) => match read_local(&path) {
                Ok(opened) => self.arrive(opened, visit.position),
                Err(message) => self.complain(message),
            },
            Some(DocumentOrigin::Remote(url)) => {
                self.fetch = Some(fetch(url, Arrival::Return(visit.position)));
            }
        }
    }

    fn arrive(&mut self, opened: Opened, position: Position) {
        let tab = self.tab_mut();
        tab.show(opened);
        tab.jump = Some(Jump::Position(position));
        self.watch_tabs();
        self.entered_document();
    }

    pub(super) fn take_fetch(&mut self) -> bool {
        let Some(fetch) = self.fetch.take() else {
            return false;
        };
        match fetch.result.try_recv() {
            Ok(Ok(opened)) => {
                self.toast = None;
                match fetch.then {
                    Arrival::Follow(jump) => self.visit(opened, jump),
                    Arrival::Return(position) => self.arrive(opened, position),
                }
            }
            Ok(Err(message)) => self.complain(message),
            Err(TryRecvError::Empty) => {
                self.fetch = Some(fetch);
                return false;
            }
            Err(TryRecvError::Disconnected) => {}
        }
        true
    }

    // ─── Changing content ────────────────────────────────────────

    pub(super) fn watch_tabs(&mut self) {
        for tab in &self.tabs {
            if let Some(path) = &tab.path {
                self.watch.add(&absolute(path));
            }
        }
    }

    /// Re-read open files that changed on disk.
    pub(super) fn reload_changed(&mut self) -> bool {
        let changed = self.watch.changed();
        let mut stale = false;
        for idx in 0..self.tabs.len() {
            let touched = self.tabs[idx]
                .path
                .as_deref()
                .is_some_and(|path| changed.iter().any(|other| same_file(other, path)));
            if touched {
                self.reload(idx);
                stale = true;
            }
        }
        // An image or a sibling document may have changed instead.
        if !changed.is_empty() && !stale {
            self.tab_mut().invalidate();
            stale = true;
        }
        if stale && self.side == Some(Side::Files) {
            self.refresh_files();
        }
        stale
    }

    pub(super) fn reload(&mut self, idx: usize) {
        let Some(path) = self.tabs[idx].path.clone() else {
            return;
        };
        // Mid-save the file can be briefly missing; the next event follows.
        if let Ok(opened) = read_local(&path) {
            self.tabs[idx].update(opened.body);
        }
    }

    /// Append what arrived on standard input, following the end if the reader
    /// was already there.
    pub(super) fn take_stream(&mut self) -> bool {
        let Some(stream) = &mut self.stream else {
            return false;
        };
        let before = stream.received.len();
        let open = loop {
            match stream.chunks.try_recv() {
                Ok(chunk) => stream.received.extend(chunk),
                Err(TryRecvError::Empty) => break true,
                Err(TryRecvError::Disconnected) => break false,
            }
        };
        let grew = stream.received.len() > before;
        if grew {
            let body = String::from_utf8_lossy(&stream.received).into_owned();
            let tab = &mut self.tabs[0];
            let at_end = tab.scroll >= tab.max_scroll() && !tab.layout.lines.is_empty();
            tab.update(body);
            tab.changed.clear();
            if at_end {
                tab.jump = Some(Jump::Position(Position {
                    block: tab.doc.blocks.len().saturating_sub(1),
                    offset: usize::MAX / 2,
                }));
            }
        }
        if !open {
            self.stream = None;
        }
        grew || !open
    }

    // ─── File sidebar ────────────────────────────────────────────

    /// Where project-wide searches and file listings start.
    pub(super) fn root(&self) -> PathBuf {
        if self.files.root.as_os_str().is_empty() {
            self.tab()
                .base_dir
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("."))
        } else {
            self.files.root.clone()
        }
    }

    pub(super) fn browse(&mut self, root: PathBuf) {
        let entries = list_dir(&root);
        let current = self.tab().path.as_deref();
        let selected = entries
            .iter()
            .position(|entry| Some(entry.path.as_path()) == current)
            .unwrap_or(0);
        self.files = FileList {
            root,
            entries,
            selected,
            offset: 0,
        };
    }

    /// Set up for a directory. With nothing to land on, go straight to picking.
    pub(super) fn start_browsing(&mut self, dir: &Path) {
        self.browse(absolute(dir));
        if self.tab().path.is_none() {
            if let Some(name) = self.files.root.file_name() {
                let name = sanitize(&name.to_string_lossy()).into_owned();
                self.tab_mut().title = format!("{name}/");
            }
            self.side = Some(Side::Files);
            self.finder = Some(Finder::files(&self.root()));
        }
    }

    fn refresh_files(&mut self) {
        let selected = self
            .files
            .entries
            .get(self.files.selected)
            .map(|entry| entry.path.clone());
        let offset = self.files.offset;
        self.browse(self.root());
        self.files.offset = offset;
        if let Some(idx) = self
            .files
            .entries
            .iter()
            .position(|entry| Some(&entry.path) == selected.as_ref())
        {
            self.files.selected = idx;
        }
    }

    /// Open a file or directory picked from a list.
    pub(super) fn open_path(&mut self, path: &Path) {
        if path.is_dir() {
            self.side = Some(Side::Files);
            self.side_focused = true;
            self.browse(path.to_path_buf());
        } else {
            self.open_file(path, None);
        }
    }

    // ─── Session ─────────────────────────────────────────────────

    /// Start from what earlier sessions left. Reading positions always apply.
    /// Tabs come back only when the reader was opened on a directory, so asking
    /// for one file gives exactly that file.
    pub(super) fn restore_session(&mut self, session: ReaderSession, browse: Option<&Path>) {
        self.remembered = session.positions;
        self.recall_position();
        let Some(dir) = browse.map(absolute) else {
            return;
        };
        for path in session.tabs.iter().filter(|path| path.starts_with(&dir)) {
            let open = |tab: &TabState| tab.path.as_deref().is_some_and(|p| same_file(p, path));
            if self.tabs.iter().any(open) {
                continue;
            }
            if let Ok(opened) = read_local(path) {
                self.tabs.push(TabState::new(opened));
                self.active = self.tabs.len() - 1;
                self.recall_position();
            }
        }
        self.active = 0;
        self.watch_tabs();
    }

    pub(super) fn save_session(&mut self) {
        self.remember_position();
        super::super::config::save_session(&self.session(super::super::config::load_session()));
    }

    /// What to save, given what is on disk by now: other readers may have
    /// closed since this one started, and their positions count too.
    pub(super) fn session(&self, on_disk: ReaderSession) -> ReaderSession {
        let mut positions = self.positions.clone();
        for saved in on_disk.positions {
            if !positions.iter().any(|ours| ours.path == saved.path) {
                positions.push(saved);
            }
        }
        positions.truncate(MAX_POSITIONS);
        let tabs: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|tab| Some(absolute(tab.path.as_deref()?)))
            .collect();
        ReaderSession {
            tabs: if tabs.is_empty() { on_disk.tabs } else { tabs },
            positions,
        }
    }

    /// Note how far the current document was read, most recent first.
    pub(super) fn remember_position(&mut self) {
        let tab = self.tab();
        if tab.view == View::Source || tab.layout.lines.is_empty() {
            return;
        }
        let Some(path) = tab.path.as_deref().map(absolute) else {
            return;
        };
        let position = tab.position();
        self.positions.retain(|saved| saved.path != path);
        self.positions.insert(0, SavedPosition { path, position });
    }

    fn recall_position(&mut self) {
        let Some(path) = self.tab().path.as_deref().map(absolute) else {
            return;
        };
        let saved = self
            .positions
            .iter()
            .chain(&self.remembered)
            .find(|saved| saved.path == path)
            .map(|saved| saved.position);
        let tab = self.tab_mut();
        if tab.jump.is_none() {
            tab.jump = saved.map(Jump::Position);
        }
    }

    /// Bookmarks may point at files, directories, or nothing.
    pub(super) fn open_bookmark(&mut self, path: &Path) {
        if path.is_dir() || is_markdown_path(path) || is_readable(path) {
            self.open_path(path);
        } else {
            self.complain(format!("can't read {}", path.display()));
        }
    }
}
