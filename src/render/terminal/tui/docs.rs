//! Opening documents and moving between them: tabs, history, links, live
//! reload, streaming input, and the saved session.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel, sync_channel};
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use url::Url;

use crate::error::SilkprintError;
use crate::render::document::Document;
use crate::render::origin::{DocumentOrigin, local_base_dir, same_remote_origin};
use crate::render::remote::{RemoteInput, fetch_remote_document};
use crate::render::source::{self, MAX_PIPED, MAX_STREAM, Pace, SourceKind};
use crate::render::terminal::config::{ReaderSession, SavedPosition};
use crate::render::terminal::layout::sanitize;
use crate::render::terminal::model::LinkTarget;

use super::files::{Entry, can_open, is_markdown, list_dir};
use super::finder::Finder;
use super::links::{open_target, resolve_link};
use super::tab::{Jump, Opened, Position, TabState};
use super::text::truncate_plain;
use super::{App, Clicks, FileList, Side};

/// Documents whose reading position is remembered.
const MAX_POSITIONS: usize = 200;

/// How long a file may be empty before it's taken for its new content.
const SAVE_PATIENCE: Duration = Duration::from_secs(1);

/// How often to look for more piped text.
pub(super) const STREAM_PATIENCE: Duration = Duration::from_millis(30);

/// The document to show for a directory: its README, else its index.
pub(super) fn landing_document(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = list_dir(dir)
        .into_iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.path)
        .filter(|path| {
            let kind = source::by_name(path);
            matches!(
                kind,
                Some(SourceKind::Markdown | SourceKind::Html | SourceKind::Text)
            )
        })
        .collect();
    files.sort_by_key(|path| !is_markdown(path));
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

/// Something to open.
#[derive(Debug, Clone)]
pub(super) enum Closed {
    File(PathBuf),
    /// From the network or a pipe, and here already.
    Bytes {
        name: Option<String>,
        bytes: Arc<Vec<u8>>,
        /// `None` for a pipe.
        url: Option<Url>,
    },
}

/// Why there is no document.
#[derive(Debug)]
pub(super) enum Unopened {
    /// It takes a password, or a different one.
    Locked(Closed),
    /// Something to show.
    Failed(String),
}

impl Closed {
    /// A file, by its absolute path.
    pub(super) fn file(path: &Path) -> Self {
        Self::File(absolute(path))
    }

    pub(super) fn origin(&self) -> Option<DocumentOrigin> {
        match self {
            Self::File(path) => Some(DocumentOrigin::local(path.clone())),
            Self::Bytes { url, .. } => url.clone().map(DocumentOrigin::remote),
        }
    }

    pub(super) fn name(&self) -> String {
        match self {
            Self::File(path) => file_name(path),
            Self::Bytes { name, .. } => match name {
                Some(name) => sanitize(name).into_owned(),
                None => "this".to_string(),
            },
        }
    }

    pub(super) fn open(self, password: Option<&str>) -> Result<Opened, Unopened> {
        let document = match &self {
            Self::File(path) => Document::open(path, password),
            Self::Bytes { name, bytes, .. } => {
                Document::from_bytes(name.as_deref(), Arc::clone(bytes), password)
            }
        };
        match document {
            Ok(document) => Ok(self.opened(document)),
            Err(SilkprintError::PdfPasswordRequired | SilkprintError::PdfPasswordIncorrect) => {
                Err(Unopened::Locked(self))
            }
            Err(error) => Err(Unopened::Failed(self.complaint(&error))),
        }
    }

    fn opened(self, document: Document) -> Opened {
        let origin = self.origin();
        let (path, base_dir) = match self {
            Self::File(path) => {
                let base_dir = local_base_dir(&path);
                (Some(path), base_dir)
            }
            Self::Bytes { url: Some(_), .. } => (None, None),
            Self::Bytes { url: None, .. } => (None, std::env::current_dir().ok()),
        };
        Opened {
            document,
            origin,
            path,
            base_dir,
        }
    }

    fn complaint(&self, error: &SilkprintError) -> String {
        let name = self.name();
        match error {
            SilkprintError::InputRead { source, .. } => format!("can't open {name}: {source}"),
            // These name the file themselves.
            SilkprintError::UnsupportedInput { what, .. } => {
                format!("can't read {name}, it's {what}")
            }
            SilkprintError::MalformedInput { format, .. } => {
                format!("can't read {name} as {format}")
            }
            error => format!("can't open {name}: {error}"),
        }
    }
}

/// Paths are kept absolute so a saved session means the same thing no matter
/// where the reader starts next time.
pub(super) fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    sanitize(&name.to_string_lossy()).into_owned()
}

/// Whether an address can lead to a web page, going by how it ends. Titles have
/// dots in them too (`/wiki/St._Petersburg`), and those aren't file types.
fn may_be_page(url: &Url) -> bool {
    let path = Path::new(url.path());
    let Some(ending) = path.extension().and_then(|ending| ending.to_str()) else {
        return true;
    };
    let is_file_type = ending.len() <= 5
        && ending.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && ending.bytes().any(|byte| byte.is_ascii_alphabetic());
    !is_file_type
        || source::by_name(path) == Some(SourceKind::Html)
        || matches!(ending, "php" | "asp" | "aspx" | "jsp" | "cgi")
}

fn same_file(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| absolute(path));
    real(a) == real(b)
}

/// A remote document on its way.
pub(super) struct Fetch {
    result: Receiver<Result<Opened, Unopened>>,
    then: Arrival,
}

/// What to do with a document once it's here.
pub(super) enum Arrival {
    /// In a tab of its own.
    Tab(Option<Jump>),
    /// Following a link: remember where we came from.
    Follow(Option<Jump>),
    /// Going through the history, back or forward.
    Travel(bool),
    /// Out of the pipe.
    Piped,
}

impl Fetch {
    /// A fetch, and where to put its result.
    pub(super) fn pending(then: Arrival) -> (Sender<Result<Opened, Unopened>>, Self) {
        let (tx, result) = channel();
        (tx, Self { result, then })
    }
}

fn fetch(url: Url, then: Arrival) -> Fetch {
    let (tx, fetch) = Fetch::pending(then);
    let _ = std::thread::Builder::new()
        .name("silkprint-fetch".to_string())
        .spawn(move || {
            let label = truncate_plain(&sanitize(url.as_str()), 60);
            let opened = fetch_remote_document(&RemoteInput::Url(url))
                .map_err(|reason| {
                    let reason = truncate_plain(&sanitize(&reason), 80);
                    Unopened::Failed(format!("can't fetch {label}: {reason}"))
                })
                .and_then(|file| {
                    let closed = Closed::Bytes {
                        name: file.name(),
                        bytes: Arc::new(file.bytes),
                        url: Some(file.url),
                    };
                    closed.open(None)
                });
            let _ = tx.send(opened);
        });
    fetch
}

/// The document piped into standard input. It keeps growing while the reader
/// is elsewhere, and it's the only copy there is.
pub(super) struct Stream {
    /// What it turned out to be, unless it's text to show as it comes.
    whole: Option<Document>,
    /// `None` once all of it is here.
    chunks: Option<Receiver<Vec<u8>>>,
    /// Bytes so far. Decoded as a whole, since a chunk can end mid-character.
    received: Vec<u8>,
    /// How much of `received` is on show.
    shown: usize,
    /// When that was put there, until it's known how long it took.
    updated: Option<Instant>,
    /// When to show more.
    due: Instant,
}

impl Stream {
    pub(super) fn stdin() -> Self {
        // A pipe can be faster than any reader. What doesn't fit waits there,
        // which holds up whoever is writing.
        let (tx, chunks) = sync_channel(16);
        let _ = std::thread::Builder::new()
            .name("silkprint-stdin".to_string())
            .spawn(move || {
                let mut stdin = std::io::stdin().lock();
                let mut buffer = vec![0; 64 * 1024];
                while let Ok(read) = stdin.read(&mut buffer) {
                    if read == 0 || tx.send(buffer[..read].to_vec()).is_err() {
                        break;
                    }
                }
            });
        Self::of(chunks)
    }

    pub(super) fn of(chunks: Receiver<Vec<u8>>) -> Self {
        Self {
            whole: None,
            chunks: Some(chunks),
            received: Vec::new(),
            shown: 0,
            updated: None,
            due: Instant::now(),
        }
    }

    /// A document that is all here already.
    pub(super) fn ended(document: Document) -> Self {
        Self {
            whole: Some(document),
            chunks: None,
            received: Vec::new(),
            shown: 0,
            updated: None,
            due: Instant::now(),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.chunks.is_some()
    }

    /// Take what has arrived, up to `limit` in all, though not so much at once
    /// that keys have to wait.
    fn receive(&mut self, limit: usize) {
        const AT_ONCE: usize = 4 * 1024 * 1024;
        let full = self.received.len() + AT_ONCE;
        while let Some(chunks) = &self.chunks
            && self.received.len() < full.min(limit)
        {
            match chunks.try_recv() {
                Ok(chunk) => self.received.extend(chunk),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.chunks = None,
            }
        }
        if self.received.len() >= limit {
            self.chunks = None;
        }
    }

    /// The document, as far as it's there.
    fn document(&self) -> Document {
        self.whole.clone().unwrap_or_else(|| {
            // What can be read bit by bit can always be read.
            source::from_bytes(None, self.received.clone()).map_or_else(
                |_| Document::markdown(String::from_utf8_lossy(&self.received)),
                Document::Text,
            )
        })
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
        let open = self.tabs.iter().position(|tab| {
            tab.path
                .as_deref()
                .is_some_and(|other| same_file(other, path))
        });
        let Some(idx) = open else {
            return self.bring(path, Arrival::Tab(jump));
        };
        self.remember_position(self.active);
        self.active = idx;
        self.start_at(jump);
        true
    }

    fn start_at(&mut self, jump: Option<Jump>) {
        if let Some(jump) = jump {
            self.tab_mut().jump = Some(jump);
            self.tab_mut().invalidate();
        }
        self.entered_document();
    }

    /// Open a document, with the password for it if there is one.
    pub(super) fn open(&self, closed: Closed) -> Result<Opened, Unopened> {
        let origin = closed.origin();
        let password = self.passwords.get(&origin).cloned();
        closed.open(password.as_deref())
    }

    pub(super) fn read(&self, path: &Path) -> Result<Opened, Unopened> {
        self.open(Closed::file(path))
    }

    /// Show a document that is here now, in the tab that asked for it.
    pub(super) fn land(&mut self, idx: usize, opened: Opened, then: Arrival) {
        match then {
            Arrival::Tab(jump) => {
                self.remember_position(self.active);
                self.tabs.push(TabState::new(opened));
                self.active = self.tabs.len() - 1;
                self.recall_position();
                self.watch_tabs();
                self.start_at(jump);
            }
            Arrival::Follow(jump) => self.visit(idx, opened, jump),
            Arrival::Travel(back) => self.arrive(idx, opened, back),
            Arrival::Piped => self.take_whole(opened),
        }
    }

    /// Reset what belonged to the document we just left.
    fn entered_document(&mut self) {
        self.fresh = true;
        self.glide = None;
        self.selection = None;
        if let Some(sheets) = &mut self.tab_mut().sheets {
            sheets.marked = None;
        }
        self.hover = None;
        self.hints = None;
        self.searching = None;
        self.clicks = Clicks::default();
        self.side_focused = false;
        self.outline_offset = 0;
    }

    pub(super) fn switch_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() && idx != self.active {
            self.remember_position(self.active);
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
        self.remember_position(self.active);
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
                    self.bring(&path, Arrival::Follow(jump));
                } else if let Some((url, jump)) = self.remote_target(url) {
                    self.say(format!("fetching {}", truncate_plain(url.as_str(), 60)));
                    self.tab_mut().fetch = Some(fetch(url, Arrival::Follow(jump)));
                } else {
                    self.open_externally(url);
                }
            }
        }
    }

    fn follow_anchor(&mut self, anchor: &str) {
        let jump = Jump::Anchor(anchor.to_string());
        if !self.leap(|tab| tab.jump_to(&jump)) {
            self.complain(format!("nothing here called #{anchor}"));
        }
    }

    /// Move somewhere else in the document, leaving a way back.
    pub(super) fn leap(&mut self, action: impl FnOnce(&mut TabState) -> bool) -> bool {
        let here = self.tab().here();
        let moved = self.move_with(action);
        if moved {
            self.tab_mut().leave(here);
        }
        moved
    }

    /// A link to a file the reader can show, with where to land in it.
    pub(super) fn local_target(&self, url: &str) -> Option<(PathBuf, Option<Jump>)> {
        let (file, anchor) = match url.split_once('#') {
            Some((file, anchor)) if !file.is_empty() => (file, Some(anchor)),
            _ => (url, None),
        };
        let path = resolve_link(file, self.tab().base_dir.as_deref()).ok()?;
        let jump = anchor.map(|anchor| Jump::Anchor(anchor.to_string()));
        can_open(&path).then_some((path, jump))
    }

    /// A link from a remote document to another one on the same host.
    pub(super) fn remote_target(&self, url: &str) -> Option<(Url, Option<Jump>)> {
        let base = self.tab().origin.as_ref()?.remote_url()?;
        let mut target = Url::parse(url).or_else(|_| base.join(url)).ok()?;
        if !same_remote_origin(base, &target) {
            return None;
        }
        // Most addresses say nothing about what's there. Coming from a web
        // page, it's most likely another one.
        let is_known = source::by_name(Path::new(target.path())).is_some();
        let is_site = may_be_page(base) && may_be_page(&target);
        if !is_known && !is_site {
            return None;
        }
        let jump = target.fragment().map(|a| Jump::Anchor(a.to_string()));
        target.set_fragment(None);
        Some((target, jump))
    }

    fn open_externally(&mut self, url: &str) {
        let label = truncate_plain(&sanitize(url), 60);
        match open_target(url, self.tab().base_dir.as_deref()) {
            Ok(target) if !self.shows_windows => {
                // Whatever it gets pasted into must not take it for more lines.
                let target: String = target
                    .to_string_lossy()
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect();
                self.copy(
                    &target,
                    "the link, since a browser would open on the other end of SSH",
                );
            }
            Ok(target) => match open::that_detached(&target) {
                Ok(()) => self.say(format!("opened {label}")),
                Err(_) => self.complain(format!("nothing here opens {label}")),
            },
            Err(reason) => self.complain(format!("not opening {label}: {reason}")),
        }
    }

    /// Show another document in a tab, leaving a way back.
    fn visit(&mut self, idx: usize, opened: Opened, jump: Option<Jump>) {
        self.remember_position(idx);
        let tab = &mut self.tabs[idx];
        let here = tab.departure();
        tab.leave(here);
        tab.show(opened);
        tab.jump = jump;
        self.changed_document(idx);
    }

    pub(super) fn travel(&mut self, back: bool) {
        let tab = self.tab();
        let history = if back { &tab.back } else { &tab.forward };
        let Some(visit) = history.last() else {
            self.say(if back {
                "nothing to go back to"
            } else {
                "nothing ahead"
            });
            return;
        };
        let (place, origin) = (visit.place.clone(), visit.origin.clone());
        if tab.origin == origin {
            let here = tab.here();
            self.tab_mut().turn(back, here);
            self.move_with(|tab| tab.jump_to(&place));
            return;
        }
        if let Some(DocumentOrigin::Local(path)) = origin {
            self.bring(&path, Arrival::Travel(back));
            return;
        }
        // The rest has been kept, a pipe because there's no other copy.
        let piped = || self.stream.as_ref().map(Stream::document);
        let document = visit.document.clone().or_else(piped);
        let opened = Opened {
            document: document.unwrap_or_else(|| Document::markdown("")),
            origin,
            path: None,
            base_dir: visit.base_dir.clone(),
        };
        self.arrive(self.active, opened, back);
    }

    /// Show the next document in a tab's history.
    fn arrive(&mut self, idx: usize, opened: Opened, back: bool) {
        self.remember_position(idx);
        let tab = &mut self.tabs[idx];
        let here = tab.departure();
        let Some(visit) = tab.turn(back, here) else {
            return;
        };
        tab.show(opened);
        tab.jump = Some(visit.place);
        self.changed_document(idx);
    }

    fn changed_document(&mut self, idx: usize) {
        self.watch_tabs();
        if idx == self.active {
            self.entered_document();
        }
    }

    /// Show what has been fetched, in the tabs it was fetched for.
    pub(super) fn take_fetches(&mut self) -> bool {
        let mut arrived = false;
        for idx in 0..self.tabs.len() {
            let Some(fetch) = self.tabs[idx].fetch.take() else {
                continue;
            };
            match fetch.result.try_recv() {
                Ok(Ok(opened)) => {
                    self.toast = None;
                    self.land(idx, opened, fetch.then);
                }
                Ok(Err(Unopened::Locked(closed))) => self.ask_password(closed, idx, fetch.then),
                Ok(Err(Unopened::Failed(message))) => self.complain(message),
                Err(TryRecvError::Empty) => {
                    self.tabs[idx].fetch = Some(fetch);
                    continue;
                }
                Err(TryRecvError::Disconnected) => {}
            }
            arrived = true;
        }
        arrived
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
            let tab = &self.tabs[idx];
            let touched = tab
                .path
                .as_deref()
                .is_some_and(|path| changed.iter().any(|other| same_file(other, path)))
                || tab
                    .emptied
                    .is_some_and(|since| since.elapsed() > SAVE_PATIENCE);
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
        // Some programs empty a file before they write it. Showing that would
        // lose the reader's place.
        let is_empty = std::fs::metadata(&path).is_ok_and(|meta| meta.len() == 0);
        if is_empty && self.tabs[idx].emptied.is_none() {
            self.tabs[idx].emptied = Some(Instant::now());
            return;
        }
        self.tabs[idx].emptied = None;
        // Mid-save the file can be briefly missing; the next event follows.
        if let Ok(opened) = self.read(&path) {
            self.tabs[idx].refresh(opened);
        }
    }

    /// Show what arrived on standard input, following the end if the reader
    /// was already there.
    pub(super) fn take_stream(&mut self, now: Instant) -> bool {
        let Some(stream) = &mut self.stream else {
            return false;
        };
        if !stream.is_open() && stream.shown == stream.received.len() {
            return false;
        }
        let was_open = stream.is_open();
        let mut pace = source::pace(&stream.received);
        stream.receive(match pace {
            Pace::Whole => MAX_PIPED,
            Pace::Gradual | Pace::Never => MAX_STREAM,
        });
        // More of it may tell more about it.
        if pace == Pace::Gradual {
            pace = source::pace(&stream.received);
        }
        if pace == Pace::Never {
            stream.chunks = None;
        }
        let ended = was_open && !stream.is_open();
        if pace != Pace::Gradual {
            if ended {
                self.take_piped();
            }
            return ended;
        }
        let is_cut = ended && stream.received.len() >= MAX_STREAM;
        // Long text takes a while to lay out. Leave most of the time for
        // reading it.
        if let Some(updated) = stream.updated.take() {
            let took = now.saturating_duration_since(updated);
            stream.due = now + took.saturating_sub(STREAM_PATIENCE * 2) * 4;
        }
        let due = ended || stream.due <= now;
        if due && stream.received.len() > stream.shown {
            // It's the one document without an origin.
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.origin.is_none()) {
                let at_end = tab.scroll >= tab.max_scroll() && !tab.layout.lines.is_empty();
                tab.update(stream.document().into_text());
                tab.changed.clear();
                if at_end {
                    tab.jump = Some(Jump::Position(Position {
                        block: tab.doc.blocks.len().saturating_sub(1),
                        offset: usize::MAX / 2,
                    }));
                }
            }
            stream.shown = stream.received.len();
            stream.updated = Some(now);
        } else if !ended {
            return false;
        }
        if is_cut {
            let limit = MAX_STREAM / (1024 * 1024);
            self.complain(format!("this goes on, showing the first {limit} MB"));
        }
        true
    }

    /// Open what came through the pipe, now that all of it is here.
    fn take_piped(&mut self) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        let bytes = std::mem::take(&mut stream.received);
        stream.shown = 0;
        if bytes.len() >= MAX_PIPED {
            let limit = MAX_PIPED / (1024 * 1024);
            self.complain(format!("this is over {limit} MB, too much for a pipe"));
            return;
        }
        let closed = Closed::Bytes {
            name: None,
            bytes: Arc::new(bytes),
            url: None,
        };
        let tab = self.tabs.iter().position(|tab| tab.origin.is_none());
        match self.open(closed) {
            Ok(opened) => self.land(tab.unwrap_or(self.active), opened, Arrival::Piped),
            Err(Unopened::Locked(closed)) => {
                self.ask_password(closed, tab.unwrap_or(self.active), Arrival::Piped);
            }
            Err(Unopened::Failed(message)) => self.complain(message),
        }
    }

    /// Show the document from the pipe where it was expected. If the reader
    /// has gone elsewhere, going back finds it.
    fn take_whole(&mut self, opened: Opened) {
        if let Some(stream) = &mut self.stream {
            stream.whole = Some(opened.document.clone());
        }
        if let Some(idx) = self.tabs.iter().position(|tab| tab.origin.is_none()) {
            self.tabs[idx].show(opened);
            self.changed_document(idx);
        }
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
        // A symlink can give the same directory two names.
        let is_here = |path: &&Path| path.parent().is_some_and(|dir| same_file(dir, &root));
        let current = self.tab().path.as_deref().filter(is_here);
        let selected = current
            .and_then(Path::file_name)
            .and_then(|name| {
                let named = |entry: &Entry| entry.path.file_name() == Some(name);
                entries.iter().position(named)
            })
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
        self.browsing = true;
        for path in session.tabs.iter().filter(|path| path.starts_with(&dir)) {
            let open = |tab: &TabState| tab.path.as_deref().is_some_and(|p| same_file(p, path));
            if self.tabs.iter().any(open) {
                continue;
            }
            if let Ok(opened) = self.read(path) {
                self.tabs.push(TabState::new(opened));
                self.active = self.tabs.len() - 1;
                self.recall_position();
            }
        }
        self.active = 0;
        self.watch_tabs();
    }

    pub(super) fn save_session(&mut self) {
        self.remember_position(self.active);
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
        let open = self.tabs.iter().filter_map(|tab| tab.path.as_deref());
        ReaderSession {
            tabs: if self.browsing {
                open.map(absolute).collect()
            } else {
                on_disk.tabs
            },
            positions,
        }
    }

    /// Note how far a tab's document was read, most recent first.
    pub(super) fn remember_position(&mut self, idx: usize) {
        let tab = &self.tabs[idx];
        if tab.layout.lines.is_empty() {
            return;
        }
        let Some(path) = tab.path.as_deref().map(absolute) else {
            return;
        };
        let position = tab.saved_position();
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
            tab.jump = saved.map(if tab.came_as_pages() {
                Jump::Page
            } else {
                Jump::Position
            });
        }
    }

    /// Bookmarks may point at files, directories, or nothing.
    pub(super) fn open_bookmark(&mut self, path: &Path) {
        if path.is_dir() || can_open(path) {
            self.open_path(path);
        } else {
            self.complain(format!("can't read {}", path.display()));
        }
    }
}
