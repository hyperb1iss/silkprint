//! One open document: its content, its layout at the current size, and where
//! the reader is in it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::RenderOptions;
use crate::render::assets::Assets;
use crate::render::document::Document;
use crate::render::origin::DocumentOrigin;
use crate::render::pages::{PagedDocument, Reflowed};
use crate::render::remote::file_name;
use crate::render::source::{SourceDocument, SourceKind};
use crate::render::terminal::caps::ColorTier;
use crate::render::terminal::compose::{Column, ComposeOptions, compose, compose_source};
use crate::render::terminal::glyphs::Glyphs;
use crate::render::terminal::highlight::{CodeLines, code_text, plain_block};
use crate::render::terminal::layout::sanitize;
use crate::render::terminal::lines::LaidOut;
use crate::render::terminal::model::{Block, LinkId, LinkTarget, OutlineItem, RenderedDoc, Span};
use crate::theme::ResolvedTheme;
use crate::warnings::WarningCollector;

use super::SEARCH_PATIENCE;
use super::colors::{Colored, Job};
use super::docs::Fetch;
use super::figures::{FigureContext, FigureKey, FigureStore};
use super::find::{Match, find};
use super::sheets::Sheets;
use super::text::truncate_plain;

/// A place in a document that survives relayout: a block and how many lines
/// into it, or a page and how many millionths of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Position {
    pub block: usize,
    pub offset: usize,
}

/// A document left behind in the back/forward history.
#[derive(Debug, Clone)]
pub(super) struct Visit {
    /// `None` for what came out of a pipe.
    pub(super) origin: Option<DocumentOrigin>,
    /// The document itself, if getting it again would take a while.
    pub(super) document: Option<Document>,
    pub(super) base_dir: Option<PathBuf>,
    pub(super) place: Jump,
}

/// Where to go once the document has a layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Jump {
    Top,
    /// Somewhere in the rendered text.
    Position(Position),
    /// Somewhere in the pages.
    Page(Position),
    Anchor(String),
    Block(usize),
    /// A 1-based line of the source file.
    SourceLine(usize),
}

/// Rendered, as written, or as pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum View {
    Rendered,
    Source,
    Pages,
}

/// A link in the document as it is shown right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkRef {
    Text(LinkId),
    Page { page: usize, index: usize },
}

/// Where a link leads.
#[derive(Debug, Clone)]
pub(super) enum Destination {
    Link(LinkTarget),
    Page {
        page: usize,
        x: Option<f32>,
        y: Option<f32>,
    },
}

/// The other form of a document, being made on its own thread.
struct Making {
    result: Receiver<Result<Made, String>>,
    /// Switch to it once it's there.
    then: Option<View>,
}

enum Made {
    Text(Reflowed),
    Pages(PagedDocument, u64),
}

/// Everything layout depends on besides the document itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LayoutKey {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) measure: usize,
    pub(super) theme: u64,
}

#[derive(Default)]
pub(super) struct Search {
    pub(super) query: String,
    pub(super) matches: Vec<Match>,
    pub(super) current: usize,
    /// The line a search in pages started from, until it has found the first
    /// match after that.
    seeking: Option<usize>,
}

/// A document as opened, before layout.
pub(super) struct Opened {
    pub(super) document: Document,
    pub(super) origin: Option<DocumentOrigin>,
    pub(super) path: Option<PathBuf>,
    pub(super) base_dir: Option<PathBuf>,
}

pub(super) struct TabState {
    pub(super) doc: RenderedDoc,
    pub(super) source: String,
    source_key: u64,
    /// What `source` was made from, and the pictures that came with it.
    kind: SourceKind,
    pub(super) assets: Assets,
    /// The document as pages: what it is, or a preview of it in print.
    pub(super) sheets: Option<Sheets>,
    /// The text of these pages has not been read into `source`.
    unread: bool,
    making: Option<Making>,
    /// When the file was found empty, which may only be a program saving it.
    pub(super) emptied: Option<Instant>,
    /// What a preview could not be made from, so as not to keep trying.
    unprintable: Option<u64>,
    /// `source` with syntax roles, once it has been shown.
    highlighted: Option<CodeLines>,
    /// Each block as parsed, to tell what a reload changed.
    fingerprints: Vec<u64>,
    /// Highlighted versions of the code in `doc`.
    colors: HashMap<u64, CodeLines>,
    /// Code in `doc` that is still plain.
    uncolored: Vec<Job>,
    pub(super) title: String,
    /// Words in the source, for estimating reading time.
    pub(super) words: usize,
    pub(super) view: View,
    pub(super) layout: LaidOut,
    /// Pixels behind each of `layout.figures`.
    pub(super) figure_keys: Vec<FigureKey>,
    laid_out_for: Option<LayoutKey>,
    pub(super) scroll: usize,
    /// The block a jump went to, and the scroll position it gave. Near the end
    /// of a document that block may be well below the top of the screen, and
    /// it's still the one being read until the page moves.
    landed: Option<(usize, usize)>,
    pub(super) height: usize,
    pub(super) folds: BTreeMap<usize, bool>,
    pub(super) search: Search,
    /// Outline entry selected with the keyboard while the sidebar has focus.
    pub(super) outline_cursor: usize,
    /// Blocks the last live reload added or changed.
    pub(super) changed: HashSet<usize>,
    pub(super) base_dir: Option<PathBuf>,
    pub(super) path: Option<PathBuf>,
    pub(super) origin: Option<DocumentOrigin>,
    pub(super) back: Vec<Visit>,
    pub(super) forward: Vec<Visit>,
    pub(super) jump: Option<Jump>,
    /// The document on its way to replace this one. Going elsewhere in the
    /// meantime drops it.
    pub(super) fetch: Option<Fetch>,
}

impl TabState {
    pub(super) fn new(opened: Opened) -> Self {
        let mut tab = Self {
            doc: RenderedDoc::default(),
            source: String::new(),
            source_key: 0,
            kind: SourceKind::Markdown,
            assets: Assets::default(),
            sheets: None,
            unread: false,
            making: None,
            emptied: None,
            unprintable: None,
            highlighted: None,
            fingerprints: Vec::new(),
            colors: HashMap::new(),
            uncolored: Vec::new(),
            title: String::new(),
            words: 0,
            view: View::Rendered,
            layout: LaidOut::default(),
            figure_keys: Vec::new(),
            laid_out_for: None,
            scroll: 0,
            landed: None,
            height: 1,
            folds: BTreeMap::new(),
            search: Search::default(),
            outline_cursor: 0,
            changed: HashSet::new(),
            base_dir: None,
            path: None,
            origin: None,
            back: Vec::new(),
            forward: Vec::new(),
            jump: None,
            fetch: None,
        };
        tab.show(opened);
        tab
    }

    /// Replace the document, starting at its top. History is kept.
    pub(super) fn show(&mut self, opened: Opened) {
        self.origin = opened
            .origin
            .or_else(|| opened.path.clone().map(DocumentOrigin::local));
        self.path = opened.path;
        self.base_dir = opened.base_dir;
        let (text, sheets) = match opened.document {
            Document::Text(text) => (text, None),
            Document::Pages(doc) => {
                let sheets = Sheets::new(doc, None);
                (SourceDocument::markdown(""), Some(sheets))
            }
        };
        self.sheets = sheets;
        self.kind = text.kind;
        self.assets = text.assets;
        self.unread = self.sheets.is_some();
        self.making = None;
        self.unprintable = None;
        self.view = if self.sheets.is_some() {
            View::Pages
        } else {
            View::Rendered
        };
        self.folds.clear();
        self.search = Search::default();
        self.changed.clear();
        self.scroll = 0;
        self.landed = None;
        self.outline_cursor = 0;
        self.fetch = None;
        self.parse(text.body);
    }

    pub(super) fn here(&self) -> Visit {
        Visit {
            origin: self.origin.clone(),
            document: None,
            base_dir: self.base_dir.clone(),
            place: self.place(),
        }
    }

    /// The same on the way to another document.
    pub(super) fn departure(&self) -> Visit {
        let is_remote = matches!(self.origin, Some(DocumentOrigin::Remote(_)));
        Visit {
            document: is_remote.then(|| self.document()),
            ..self.here()
        }
    }

    fn document(&self) -> Document {
        match &self.sheets {
            Some(sheets) if self.came_as_pages() => Document::Pages(sheets.doc.clone()),
            _ => Document::Text(SourceDocument {
                kind: self.kind.clone(),
                body: self.source.clone(),
                title: None,
                assets: self.assets.clone(),
            }),
        }
    }

    /// Leave a way back to `here`, on the way somewhere new.
    pub(super) fn leave(&mut self, here: Visit) {
        self.back.push(here);
        self.forward.clear();
        self.fetch = None;
    }

    /// Take the next step through the history, back or forward.
    /// `here` goes at the other end of it.
    pub(super) fn turn(&mut self, back: bool, here: Visit) -> Option<Visit> {
        let (from, to) = if back {
            (&mut self.back, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.back)
        };
        let visit = from.pop()?;
        to.push(here);
        self.fetch = None;
        Some(visit)
    }

    /// Take a new version of the document, keeping the reader's place.
    pub(super) fn refresh(&mut self, opened: Opened) {
        match (opened.document, self.came_as_pages()) {
            (Document::Pages(doc), true) => {
                let place = self.place();
                let mut sheets = Sheets::new(doc, None);
                sheets.search(&self.search.query, 0);
                self.sheets = Some(sheets);
                self.unread = true;
                self.making = None;
                // It may not have got to where a link led yet.
                self.jump.get_or_insert(place);
                self.invalidate();
            }
            (Document::Text(text), false) => {
                self.kind = text.kind;
                self.assets = text.assets;
                self.update(text.body);
                // The text may be the same around a new picture.
                self.invalidate();
            }
            (document, _) => self.show(Opened { document, ..opened }),
        }
    }

    /// Take new content for the same document, keeping the reader's place and
    /// noting which blocks are new.
    pub(super) fn update(&mut self, body: String) {
        if body == self.source {
            return;
        }
        let before: HashSet<u64> = self.fingerprints.drain(..).collect();
        let folds = std::mem::take(&mut self.folds);
        let headings = |doc: &RenderedDoc| doc.blocks.iter().map(fold_fingerprint).collect();
        let old: Vec<u64> = headings(&self.doc);
        self.parse(body);
        let new: Vec<u64> = headings(&self.doc);
        self.folds = moved_folds(&folds, &old, &new);
        self.changed = (0..self.fingerprints.len())
            .filter(|idx| !before.contains(&self.fingerprints[*idx]))
            .collect();
    }

    fn parse(&mut self, body: String) {
        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, &body);
        let mut warnings = WarningCollector::new();
        crate::render::markdown::check_content(root, &mut warnings);
        let doc = crate::render::terminal::walk::walk_with_origin(
            root,
            &mut warnings,
            self.origin.as_ref(),
        );
        self.fingerprints = doc.blocks.iter().map(block_fingerprint).collect();
        let mut old = std::mem::replace(&mut self.doc, doc);
        self.recolor(&mut old);
        let fallback = match &self.origin {
            Some(DocumentOrigin::Local(path)) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            Some(DocumentOrigin::Remote(url)) => {
                file_name(url).or_else(|| url.host_str().map(str::to_string))
            }
            None => None,
        };
        let fallback = fallback.unwrap_or_else(|| "untitled".to_string());
        // What looks like the title of a PDF often isn't.
        let title = self.doc.title.as_deref().filter(|_| !self.came_as_pages());
        self.title = sanitize(title.unwrap_or(&fallback)).into_owned();
        self.words = body.split_whitespace().count();
        let mut hasher = DefaultHasher::new();
        body.hash(&mut hasher);
        self.source_key = hasher.finish();
        self.source = body;
        self.highlighted = None;
        self.invalidate();
    }

    pub(super) fn invalidate(&mut self) {
        self.laid_out_for = None;
    }

    // ─── Text and pages ──────────────────────────────────────────

    /// Whether this is a PDF rather than text that could be printed as one.
    pub(super) fn came_as_pages(&self) -> bool {
        self.sheets
            .as_ref()
            .is_some_and(|sheets| sheets.made_from.is_none())
    }

    pub(super) fn is_making(&self) -> bool {
        self.making.is_some()
    }

    /// Show the document another way, at the same place. A form that isn't
    /// there yet gets made first.
    pub(super) fn show_as(&mut self, view: View, context: &Arc<FigureContext>) {
        if view == self.view {
            if let Some(making) = &mut self.making {
                making.then = None;
            }
            return;
        }
        let there = match view {
            View::Pages => self.sheets.is_some(),
            View::Rendered | View::Source => !self.unread,
        };
        if there {
            self.switch_to(view);
        } else {
            self.make(Some(view), context);
        }
    }

    fn switch_to(&mut self, view: View) {
        if view == self.view {
            return;
        }
        // Keep a jump that hasn't happened yet; it knows better.
        if self.jump.is_none() && !self.layout.lines.is_empty() {
            self.jump = Some(match view {
                // A title page has no counterpart in the text.
                _ if self.scroll == 0 => Jump::Top,
                View::Pages => {
                    let (block, offset) = self
                        .sheets
                        .as_ref()
                        .map_or((0, 0), |sheets| sheets.place_of_line(self.source_line()));
                    Jump::Page(Position { block, offset })
                }
                View::Rendered | View::Source => Jump::SourceLine(self.source_line()),
            });
        }
        self.landed = None;
        self.view = view;
        self.invalidate();
    }

    /// Make whatever the current view needs and doesn't have: up to date pages
    /// for a preview, or text if pages can't be shown.
    pub(super) fn keep_up(&mut self, shows_pages: bool, context: &Arc<FigureContext>) {
        if self.making.is_some() {
            return;
        }
        if self.view == View::Pages && !shows_pages {
            self.show_as(View::Rendered, context);
        } else if self.view == View::Pages {
            let print = self.print_key(context);
            let stale = self
                .sheets
                .as_ref()
                .is_none_or(|sheets| sheets.made_from.is_some_and(|key| key != print));
            if self.wants_headings() || (stale && self.unprintable != Some(print)) {
                self.make(None, context);
            }
        } else if self.unread {
            self.make(None, context);
        }
    }

    /// Whether the headings in the text of a PDF are wanted, for lack of a
    /// table of contents.
    fn wants_headings(&self) -> bool {
        self.unread
            && self
                .sheets
                .as_ref()
                .is_some_and(|sheets| sheets.outline.is_empty())
    }

    /// Identifies what a preview is made from.
    fn print_key(&self, context: &FigureContext) -> u64 {
        let mut hasher = DefaultHasher::new();
        (self.source_key, context.theme_key).hash(&mut hasher);
        hasher.finish()
    }

    fn make(&mut self, then: Option<View>, context: &Arc<FigureContext>) {
        let (tx, result) = channel();
        let builder = std::thread::Builder::new()
            .name("silkprint-pages".to_string())
            .stack_size(MAKER_STACK);
        let started = if let Some(sheets) = self.sheets.as_ref().filter(|_| self.unread) {
            let doc = sheets.doc.clone();
            builder.spawn(move || {
                let text = doc.reflow().map(Made::Text);
                let _ = tx.send(text.map_err(|error| error.to_string()));
            })
        } else {
            let (source, path) = (self.source.clone(), self.path.clone());
            let (key, context) = (self.print_key(context), Arc::clone(context));
            let options = RenderOptions {
                font_dirs: context.font_dirs.to_vec(),
                assets: self.assets.clone(),
                title_page: self.kind.has_own_title().then_some(false),
                ..RenderOptions::default()
            };
            builder.spawn(move || {
                let printed = print(&source, path.as_deref(), &options, &context.theme);
                let _ = tx.send(printed.map(|doc| Made::Pages(doc, key)));
            })
        };
        if started.is_ok() {
            self.making = Some(Making { result, then });
        }
    }

    /// Take the other form once it's made, waiting up to `patience` for it.
    /// `Some` if it arrived, with what went wrong if it did.
    pub(super) fn take_made(
        &mut self,
        patience: Duration,
        context: &FigureContext,
    ) -> Option<Result<(), String>> {
        let making = self.making.as_ref()?;
        let result = if patience.is_zero() {
            match making.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err("this document broke the PDF engine".into()),
            }
        } else {
            match making.result.recv_timeout(patience) {
                Ok(result) => result,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {
                    Err("this document broke the PDF engine".into())
                }
            }
        };
        let then = self.making.take().and_then(|making| making.then);
        let outcome = match result {
            Ok(Made::Text(text)) => {
                self.unread = false;
                let lines = text.markdown.lines().count();
                if let Some(sheets) = &mut self.sheets {
                    sheets.align_with_lines(&text.page_lines, lines);
                    sheets.figures = text.figures.into();
                }
                self.update(text.markdown);
                // All of it is new, which is not worth pointing out.
                self.changed.clear();
                if let Some(sheets) = &mut self.sheets {
                    sheets.borrow_outline(&self.doc);
                }
                Ok(())
            }
            Ok(Made::Pages(doc, key)) => {
                let mut sheets = Sheets::new(doc, Some(key));
                sheets.align_with_headings(&self.doc, self.source.lines().count());
                if self.view == View::Pages {
                    let place = self.place();
                    sheets.search(&self.search.query, 0);
                    self.jump.get_or_insert(place);
                }
                self.sheets = Some(sheets);
                self.invalidate();
                Ok(())
            }
            Err(message) => {
                if self.unread {
                    self.unread = false;
                } else {
                    self.unprintable = Some(self.print_key(context));
                }
                if self.sheets.is_none() || !matches!(then, Some(View::Rendered)) {
                    return Some(Err(message));
                }
                Err(message)
            }
        };
        if let Some(view) = then {
            self.switch_to(view);
        }
        Some(outcome)
    }

    /// Where the reader is, in terms that hold in any view.
    pub(super) fn place(&self) -> Jump {
        match self.view {
            View::Rendered => Jump::Position(self.position()),
            View::Source => Jump::SourceLine(self.source_line()),
            View::Pages => Jump::Page(self.position()),
        }
    }

    /// The place to come back to in a later session. Pages for a PDF, since
    /// its text may not have been read by then.
    pub(super) fn saved_position(&self) -> Position {
        let as_pages = self.came_as_pages();
        match (&self.sheets, self.view) {
            (_, View::Pages) if as_pages => self.position(),
            (Some(sheets), _) if as_pages => {
                let (block, offset) = sheets.place_of_line(self.source_line());
                Position { block, offset }
            }
            (_, View::Rendered) => self.position(),
            _ => Position {
                block: self.current_block(),
                offset: 0,
            },
        }
    }

    /// The table of contents of what's on show.
    pub(super) fn outline(&self) -> &[OutlineItem] {
        match (&self.sheets, self.view) {
            (Some(sheets), View::Pages) => &sheets.outline,
            _ => &self.doc.outline,
        }
    }

    pub(super) fn destination(&self, link: LinkRef) -> Option<Destination> {
        match link {
            LinkRef::Text(id) => self.doc.links.get(id).cloned().map(Destination::Link),
            LinkRef::Page { page, index } => {
                use crate::render::pages::LinkTarget as Target;
                Some(match self.sheets.as_ref()?.link(page, index)?.target {
                    Target::Url(url) => Destination::Link(LinkTarget::Url(url)),
                    Target::Page { page, x, y } => Destination::Page { page, x, y },
                })
            }
        }
    }

    /// The page being read, counted from 0.
    pub(super) fn current_page(&self) -> Option<usize> {
        let sheets = self.sheets.as_ref().filter(|_| self.view == View::Pages)?;
        // Whichever takes up the middle of the screen.
        Some(sheets.page_at(self.scroll + self.height / 2))
    }

    /// Go to the next page, or back to the top of this one and then the ones
    /// before.
    pub(super) fn step_page(&mut self, forward: bool) {
        let Some(sheets) = &self.sheets else { return };
        let (page, share) = sheets.share_of(self.scroll + 1);
        let next = match (forward, share) {
            (true, _) => page + 1,
            (false, 0..=100_000) => page.saturating_sub(1),
            (false, _) => page,
        };
        self.go_to_page(next.min(sheets.page_count() - 1), None);
    }

    /// Bring a page to the top, or a place on it.
    pub(super) fn go_to_page(&mut self, page: usize, y: Option<f32>) {
        let Some(sheets) = &self.sheets else { return };
        let line = match y {
            // Some room above, for the reader to see it begins there.
            Some(y) => sheets.line_at(page, y).map(|line| line.saturating_sub(2)),
            None => sheets.line_of_share(page, 0),
        };
        if let Some(line) = line {
            self.scroll_to(line);
        }
        self.landed = None;
    }

    // ─── Code colors ─────────────────────────────────────────────

    /// Color the code in a freshly parsed document from what is already
    /// known, and list the rest.
    fn recolor(&mut self, old: &mut RenderedDoc) {
        let old = old.code_blocks_mut();
        let mut used = HashSet::new();
        self.uncolored.clear();
        for (lang, lines) in self.doc.code_blocks_mut() {
            let job = Job::new(lang, code_text(lines));
            let first = used.insert(job.key);
            if let Some(colored) = self.colors.get(&job.key) {
                lines.clone_from(colored);
                continue;
            }
            // A block being written keeps the colors it has so far.
            let earlier = old.iter().find(|(old_lang, old)| {
                *old_lang == lang
                    && old.first().map(|line| line_text(line))
                        == lines.first().map(|line| line_text(line))
            });
            if let Some((_, earlier)) = earlier {
                for (line, known) in lines.iter_mut().zip(earlier.iter()) {
                    if line_text(line) != line_text(known) {
                        break;
                    }
                    line.clone_from(known);
                }
            }
            if first {
                self.uncolored.push(job);
            }
        }
        self.colors.retain(|key, _| used.contains(key));
    }

    /// Code on show that has no colors yet.
    pub(super) fn uncolored(&self) -> Vec<Job> {
        match self.view {
            View::Rendered => self.uncolored.clone(),
            View::Source if self.highlighted.is_some() || self.source.len() > MAX_HIGHLIGHTED => {
                Vec::new()
            }
            View::Source => vec![Job::new("markdown", self.source.clone())],
            View::Pages => Vec::new(),
        }
    }

    /// Take highlighted code. Returns whether any of it belongs here.
    pub(super) fn color(&mut self, batch: &[Colored]) -> bool {
        if batch.is_empty() {
            return false;
        }
        let mut colored = false;
        for (key, lines) in batch {
            if let Some(at) = self.uncolored.iter().position(|job| job.key == *key) {
                self.uncolored.swap_remove(at);
                self.colors.insert(*key, lines.clone());
                colored = true;
            }
        }
        if colored {
            for (lang, lines) in self.doc.code_blocks_mut() {
                if let Some(known) = self.colors.get(&Job::new(lang, code_text(lines)).key) {
                    lines.clone_from(known);
                }
            }
        }
        if self.view == View::Source && self.highlighted.is_none() {
            let key = Job::new("markdown", self.source.clone()).key;
            if let Some((_, lines)) = batch.iter().find(|(done, _)| *done == key) {
                self.highlighted = Some(lines.clone());
                colored = true;
            }
        }
        if colored {
            self.invalidate();
        }
        colored
    }

    // ─── Layout ──────────────────────────────────────────────────

    /// Lay out for `key` if anything changed, keeping the reader's place.
    /// Returns whether it did.
    pub(super) fn ensure_layout(
        &mut self,
        key: LayoutKey,
        context: &Arc<FigureContext>,
        figures: &mut FigureStore,
        glyphs: Glyphs,
    ) -> bool {
        self.height = key.height.max(1);
        if self.laid_out_for == Some(key) {
            return false;
        }
        let position = self.position();
        let landed = self.landed_block();
        let max_rows = u16::try_from(key.height.saturating_sub(3).max(8)).unwrap_or(u16::MAX);
        let sizes = figures.sizes(context, max_rows);
        let options = ComposeOptions {
            width: key.width,
            measure: key.measure,
            column: Column::Center,
            color: ColorTier::TrueColor,
            glyphs,
            figures: &sizes,
            folds: &self.folds,
            split_words: true,
        };
        self.layout = match self.view {
            View::Pages => self
                .sheets
                .as_mut()
                .map_or_else(LaidOut::default, |sheets| {
                    sheets.lay_out(key.width, key.height, key.measure, context.cell)
                }),
            View::Rendered => compose(&self.doc, &context.theme, &options),
            View::Source => match &self.highlighted {
                Some(code) => compose_source(code, &context.theme, &options),
                None => compose_source(&plain_block(&self.source), &context.theme, &options),
            },
        };
        let missing = sizes.into_missing();
        self.figure_keys = self
            .layout
            .figures
            .iter()
            .map(|figure| context.key(&figure.source))
            .collect();
        figures.load(missing, context);
        figures.retain_used(&self.figure_keys);
        self.laid_out_for = Some(key);

        self.go_to(position);
        self.landed = landed.map(|block| (block, self.scroll));
        self.refresh_matches();
        if let Some(jump) = self.jump.take() {
            self.jump_to(&jump);
        }
        true
    }

    pub(super) fn max_scroll(&self) -> usize {
        self.layout.lines.len().saturating_sub(self.height)
    }

    pub(super) fn scroll_to(&mut self, line: usize) {
        self.scroll = line.min(self.max_scroll());
    }

    pub(super) fn position(&self) -> Position {
        if let (Some(sheets), View::Pages) = (&self.sheets, self.view) {
            let (block, offset) = sheets.share_of(self.scroll);
            return Position { block, offset };
        }
        let Some(block) = self.layout.block_at(self.scroll) else {
            return Position::default();
        };
        Position {
            block,
            offset: self.scroll - self.layout.blocks[block].start,
        }
    }

    /// Go to a position in the current view.
    pub(super) fn go_to(&mut self, position: Position) {
        if let (Some(sheets), View::Pages) = (&self.sheets, self.view) {
            if let Some(line) = sheets.line_of_share(position.block, position.offset) {
                self.scroll_to(line);
            }
            return;
        }
        let line = self
            .layout
            .blocks
            .get(position.block)
            .map_or(self.scroll, |range| {
                // A block that shrank must not push us into the next one. The
                // blank line after it still counts as its own.
                range.start + position.offset.min(range.len() + 1)
            });
        let top = position == Position::default();
        self.scroll_to(if top { 0 } else { line });
    }

    /// Resolve a jump against the current layout. `false` if it leads nowhere.
    pub(super) fn jump_to(&mut self, jump: &Jump) -> bool {
        match jump {
            Jump::Top => self.scroll_to(0),
            Jump::Position(position) if self.view == View::Rendered => self.go_to(*position),
            Jump::Position(Position { block, .. }) | Jump::Block(block) => self.go_to_block(*block),
            Jump::Page(position) if self.view == View::Pages => self.go_to(*position),
            Jump::Page(Position { block, offset }) => {
                let line = self
                    .sheets
                    .as_ref()
                    .map_or(1, |sheets| sheets.text_line(*block, *offset));
                self.go_to_line(line);
            }
            Jump::Anchor(anchor) => {
                let anchor = anchor.trim_start_matches('#');
                if let Some(page) = page_anchor(anchor).filter(|_| self.came_as_pages()) {
                    return self.jump_to(&Jump::Page(Position {
                        block: page,
                        offset: 0,
                    }));
                }
                let Some(block) = self.doc.anchor_block(anchor) else {
                    return false;
                };
                self.go_to_block(block);
            }
            Jump::SourceLine(line) => self.go_to_line(*line),
        }
        true
    }

    /// Go to a 1-based line of the source.
    fn go_to_line(&mut self, line: usize) {
        match self.view {
            View::Rendered => self.go_to_block(self.block_at_source_line(line)),
            View::Source => self.go_to(Position {
                block: line.saturating_sub(1),
                offset: 0,
            }),
            View::Pages => {
                if let Some(sheets) = &self.sheets {
                    let (block, offset) = sheets.place_of_line(line);
                    self.go_to(Position { block, offset });
                }
            }
        }
    }

    /// Bring a block of the rendered document to the top, unfolding whatever
    /// hides it.
    pub(super) fn go_to_block(&mut self, block: usize) {
        if self.view == View::Pages {
            self.go_to_line(self.source_line_of(block) + 1);
            return;
        }
        if self.view == View::Source {
            let line = self.source_line_of(block);
            self.scroll_to(self.layout.blocks.get(line).map_or(0, |range| range.start));
        } else if self.reveal(block) {
            self.invalidate();
            self.jump = Some(Jump::Block(block));
        } else if let Some(range) = self.layout.blocks.get(block) {
            self.scroll_to(range.start.saturating_sub(1));
        }
        self.landed = Some((block, self.scroll));
    }

    fn landed_block(&self) -> Option<usize> {
        self.landed
            .filter(|(_, scroll)| *scroll == self.scroll)
            .map(|(block, _)| block)
    }

    // ─── Source mapping ──────────────────────────────────────────

    /// 0-based source line where a rendered block starts.
    fn source_line_of(&self, block: usize) -> usize {
        self.doc
            .source_lines
            .get(block)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1)
    }

    fn block_at_source_line(&self, line: usize) -> usize {
        self.doc
            .source_lines
            .iter()
            .rposition(|start| *start <= line)
            .unwrap_or(0)
    }

    /// 1-based source line of what's being read.
    pub(super) fn source_line(&self) -> usize {
        match self.view {
            View::Source => self.position().block + 1,
            View::Rendered => self.source_line_of(self.current_block()) + 1,
            View::Pages => self.sheets.as_ref().map_or(1, |sheets| {
                // What the reader sees first is a little below the edge.
                let (page, share) = sheets.share_of(self.scroll);
                sheets.text_line(page, share)
            }),
        }
    }

    // ─── Outline and folds ───────────────────────────────────────

    /// The rendered block being read.
    pub(super) fn current_block(&self) -> usize {
        if let Some(block) = self.landed_block() {
            return block;
        }
        match self.view {
            View::Rendered => {
                // The block a line or two down is what the reader sees first.
                let probe = (self.scroll + 2).min(self.layout.lines.len().saturating_sub(1));
                self.layout.block_at(probe).unwrap_or(0)
            }
            View::Source | View::Pages => self.block_at_source_line(self.source_line()),
        }
    }

    /// Index into the outline of the section being read.
    pub(super) fn current_heading(&self) -> Option<usize> {
        if let (Some(sheets), View::Pages) = (&self.sheets, self.view) {
            // Landing on a page remembers the entry itself.
            return self
                .landed_block()
                .or_else(|| sheets.entry_near(self.scroll, self.height / 4));
        }
        let block = self.current_block();
        self.doc
            .outline
            .iter()
            .rposition(|item| item.block_index <= block)
    }

    /// Go to the next or previous heading. Back goes to the start of the
    /// section being read first, unless we're already there.
    pub(super) fn step_heading(&mut self, forward: bool) {
        let current = self.current_heading();
        let next = match (current, forward) {
            (None, true) => Some(0),
            (Some(idx), true) => Some(idx + 1),
            (None, false) => None,
            (Some(idx), false) => {
                let start = self.outline_line(idx).unwrap_or(0);
                if self.landed_block().is_none() && self.scroll > start {
                    Some(idx)
                } else {
                    idx.checked_sub(1)
                }
            }
        };
        if let Some(idx) = next.filter(|idx| *idx < self.outline().len()) {
            self.go_to_entry(idx);
        }
    }

    /// Go to an entry of the outline.
    pub(super) fn go_to_entry(&mut self, idx: usize) {
        if self.view == View::Pages {
            if let Some(line) = self.outline_line(idx) {
                self.scroll_to(line.saturating_sub(1));
                self.landed = Some((idx, self.scroll));
            }
        } else if let Some(item) = self.doc.outline.get(idx) {
            self.go_to_block(item.block_index);
        }
    }

    /// About where an outline entry is, for a mark on the scrollbar.
    pub(super) fn rough_outline_line(&self, idx: usize) -> Option<usize> {
        match (&self.sheets, self.view) {
            (Some(sheets), View::Pages) => sheets.rough_line(idx),
            _ => self.outline_line(idx),
        }
    }

    /// The line an outline entry is drawn on.
    pub(super) fn outline_line(&self, idx: usize) -> Option<usize> {
        let block = self.outline().get(idx)?.block_index;
        let row = match self.view {
            View::Pages => return self.sheets.as_ref()?.entry_line(idx),
            View::Rendered => block,
            View::Source => self.source_line_of(block),
        };
        self.layout.blocks.get(row).map(|range| range.start)
    }

    /// Titles from the document root down to the section being read.
    pub(super) fn breadcrumbs(&self) -> Vec<&str> {
        let Some(current) = self.current_heading() else {
            return Vec::new();
        };
        let mut level = u8::MAX;
        let mut out: Vec<&str> = Vec::new();
        for item in self.outline()[..=current].iter().rev() {
            if item.level < level {
                level = item.level;
                out.push(&item.title);
            }
        }
        out.reverse();
        out
    }

    /// Fold or unfold what's at the top of the screen: a details block, or the
    /// section being read. Returns the new state.
    pub(super) fn toggle_fold(&mut self) -> Option<bool> {
        let block = self.current_block();
        let target = if matches!(self.doc.blocks.get(block), Some(Block::Details { .. })) {
            block
        } else {
            self.doc.outline.get(self.current_heading()?)?.block_index
        };
        Some(self.set_fold(target))
    }

    /// Flip one fold, keeping it on screen.
    pub(super) fn set_fold(&mut self, target: usize) -> bool {
        let open = !self.is_open(target);
        self.folds.insert(target, open);
        self.invalidate();
        // Folding something we're deep inside would strand us past its end.
        let start = self
            .layout
            .blocks
            .get(target)
            .map_or(0, |range| range.start);
        if start < self.scroll {
            self.jump = Some(Jump::Position(Position {
                block: target,
                offset: 0,
            }));
        }
        self.landed = Some((target, self.scroll));
        open
    }

    /// Whether `block` is drawn with a disclosure marker to click.
    pub(super) fn has_fold_marker(&self, block: usize) -> bool {
        matches!(self.doc.blocks.get(block), Some(Block::Details { .. })) || !self.is_open(block)
    }

    /// Fold every section below the title, or unfold everything.
    pub(super) fn toggle_all_folds(&mut self) -> bool {
        let sections: Vec<usize> = self
            .doc
            .outline
            .iter()
            .filter(|item| item.level > 1)
            .map(|item| item.block_index)
            .collect();
        let open = sections.iter().any(|block| !self.is_open(*block));
        let block = self.current_block();
        for section in sections {
            self.folds.insert(section, open);
        }
        self.invalidate();
        let visible = if open {
            block
        } else {
            self.folded_ancestor(block).unwrap_or(block)
        };
        self.jump = Some(Jump::Position(Position {
            block: visible,
            offset: 0,
        }));
        open
    }

    pub(super) fn is_open(&self, block: usize) -> bool {
        self.folds
            .get(&block)
            .copied()
            .unwrap_or_else(|| match self.doc.blocks.get(block) {
                Some(Block::Details { open, .. }) => *open,
                _ => true,
            })
    }

    /// The outermost folded heading hiding `block`, if any.
    fn folded_ancestor(&self, block: usize) -> Option<usize> {
        self.hiding(block).last()
    }

    /// Folded headings whose section contains `block`, innermost first.
    fn hiding(&self, block: usize) -> impl Iterator<Item = usize> + '_ {
        let mut level = match self.doc.blocks.get(block) {
            Some(block) => match block.uncentered() {
                Block::Heading { level, .. } => *level,
                _ => u8::MAX,
            },
            None => u8::MAX,
        };
        self.doc.outline.iter().rev().filter_map(move |item| {
            if item.block_index < block && item.level < level {
                level = item.level;
                return (!self.is_open(item.block_index)).then_some(item.block_index);
            }
            None
        })
    }

    /// Unfold every section hiding `block`, and `block` itself: going somewhere
    /// means wanting to read it. Returns whether anything was folded.
    fn reveal(&mut self, block: usize) -> bool {
        let mut hiding: Vec<usize> = self.hiding(block).collect();
        if !self.is_open(block) {
            hiding.push(block);
        }
        for heading in &hiding {
            self.folds.insert(*heading, true);
        }
        !hiding.is_empty()
    }

    // ─── Search ──────────────────────────────────────────────────

    pub(super) fn clear_search(&mut self) {
        self.search = Search::default();
        if let Some(sheets) = &mut self.sheets {
            sheets.search("", 0);
        }
    }

    /// Search as typed: jump to the first match at or after `from`.
    ///
    /// Pages are searched in the background. The screen stays where it is until
    /// there's something to show, or every letter would flash the page where
    /// the search began.
    pub(super) fn search_from(&mut self, from: usize) {
        self.search.seeking = Some(from);
        self.search.current = 0;
        self.refresh_matches();
        self.seek();
        let deadline = Instant::now() + SEARCH_PATIENCE;
        while self.search.seeking.is_some() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            self.poll_search(left);
        }
    }

    pub(super) fn is_searching(&self) -> bool {
        self.view == View::Pages && self.sheets.as_ref().is_some_and(Sheets::searching)
    }

    /// Take in what a search through pages found since, waiting up to `patience`
    /// for it. Returns whether that was anything.
    pub(super) fn poll_search(&mut self, patience: Duration) -> bool {
        let current = self
            .search
            .matches
            .get(self.search.current)
            .map(Match::line);
        let Some(sheets) = &mut self.sheets else {
            return false;
        };
        let Some(arrived) = sheets.poll_search(patience) else {
            return false;
        };
        if self.view != View::Pages {
            return false;
        }
        // Hits on earlier pages push the current one back.
        if let Some(line) = current.filter(|_| self.search.seeking.is_none()) {
            let page = sheets.page_at(line);
            let before = arrived.iter().filter(|(other, _)| *other < page);
            self.search.current += before.map(|(_, hits)| hits).sum::<usize>();
        }
        self.refresh_matches();
        self.seek();
        true
    }

    /// Go to the first match after where the search started, once it's found.
    fn seek(&mut self) {
        let Some(from) = self.search.seeking else {
            return;
        };
        let ahead = self
            .search
            .matches
            .iter()
            .position(|hit| hit.line() >= from);
        if ahead.is_none() && self.is_searching() {
            return;
        }
        self.search.seeking = None;
        self.search.current = ahead.unwrap_or(0);
        let hit = self.search.matches.get(self.search.current);
        if hit.is_none_or(|hit| self.shows_well(hit.line(), from)) {
            self.scroll_to(from);
        } else {
            self.show_match();
        }
    }

    pub(super) fn step_match(&mut self, forward: bool) {
        let len = self.search.matches.len();
        if len == 0 {
            return;
        }
        let step = if forward { 1 } else { len - 1 };
        self.search.seeking = None;
        self.search.current = (self.search.current + step) % len;
        self.show_match();
    }

    /// Scroll so the current match is comfortably on screen.
    fn show_match(&mut self) {
        let Some(line) = self
            .search
            .matches
            .get(self.search.current)
            .map(Match::line)
        else {
            return;
        };
        if !self.shows_well(line, self.scroll) {
            self.scroll_to(line.saturating_sub(self.height / 3));
        }
    }

    /// Whether a line is on screen, and not at its edge, when scrolled to
    /// `top`.
    fn shows_well(&self, line: usize, top: usize) -> bool {
        let margin = (self.height / 5).min(4);
        (top + margin..(top + self.height).saturating_sub(margin)).contains(&line)
    }

    fn refresh_matches(&mut self) {
        self.search.matches = match (&mut self.sheets, self.view) {
            (Some(sheets), View::Pages) => {
                let from = self.search.seeking.unwrap_or(self.scroll);
                sheets.search(&self.search.query, from);
                sheets.matches()
            }
            _ => find(&self.layout.lines, &self.search.query),
        };
        self.search.current = self
            .search
            .current
            .min(self.search.matches.len().saturating_sub(1));
    }
}

/// Typesetting recurses with the document's nesting.
const MAKER_STACK: usize = 64 * 1024 * 1024;

/// Typeset a document as it would be printed.
fn print(
    source: &str,
    path: Option<&std::path::Path>,
    options: &RenderOptions,
    theme: &ResolvedTheme,
) -> Result<PagedDocument, String> {
    let mut warnings = WarningCollector::new();
    crate::render::frontmatter::extract(source)
        .and_then(|(front_matter, body)| {
            crate::render::render_pipeline(
                &body,
                front_matter.as_ref(),
                path,
                options,
                theme,
                &mut warnings,
            )
        })
        .and_then(|pdf| PagedDocument::open(pdf.bytes, None))
        .map_err(|error| {
            let reason = error.to_string();
            format!("can't print this: {}", truncate_plain(&reason, 120))
        })
}

/// `page=12`, the way browsers and PDF viewers link to a page. Counts from 0.
fn page_anchor(anchor: &str) -> Option<usize> {
    let mut parts = anchor.split('&');
    let page = parts.find_map(|part| part.strip_prefix("page="))?;
    page.parse::<usize>().ok()?.checked_sub(1)
}

/// Highlighting is a pleasure up to a point; a huge file should just open.
const MAX_HIGHLIGHTED: usize = 512 * 1024;

fn line_text(line: &[Span]) -> String {
    line.iter().map(|span| span.text.as_str()).collect()
}

/// Where folded blocks are after an edit: the same heading, even if something
/// was added above it. Among several with the same text, count from the top.
fn moved_folds(folds: &BTreeMap<usize, bool>, old: &[u64], new: &[u64]) -> BTreeMap<usize, bool> {
    folds
        .iter()
        .filter_map(|(idx, folded)| {
            let block = old.get(*idx)?;
            let earlier = old[..*idx].iter().filter(|other| *other == block).count();
            let mut same = (0..new.len()).filter(|idx| new[*idx] == *block);
            Some((same.nth(earlier)?, *folded))
        })
        .collect()
}

/// Identifies a fold by what shows when it's closed, so that it stays open
/// while what's inside changes.
fn fold_fingerprint(block: &Block) -> u64 {
    let Block::Details { summary, .. } = block.uncentered() else {
        return block_fingerprint(block);
    };
    let mut hasher = DefaultHasher::new();
    summary.hash(&mut hasher);
    hasher.finish()
}

/// Identifies a block by what it says.
fn block_fingerprint(block: &Block) -> u64 {
    let mut hasher = DefaultHasher::new();
    block.hash(&mut hasher);
    hasher.finish()
}
