//! One open document: its content, its layout at the current size, and where
//! the reader is in it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::render::origin::DocumentOrigin;
use crate::render::terminal::caps::ColorTier;
use crate::render::terminal::compose::{Column, ComposeOptions, compose, compose_source};
use crate::render::terminal::glyphs::Glyphs;
use crate::render::terminal::highlight::{CodeLines, code_text, plain_block};
use crate::render::terminal::layout::sanitize;
use crate::render::terminal::lines::LaidOut;
use crate::render::terminal::model::{Block, RenderedDoc, Span};
use crate::warnings::WarningCollector;

use super::colors::{Colored, Job};
use super::docs::Fetch;
use super::figures::{FigureContext, FigureKey, FigureStore};
use super::find::{Match, find};

/// A place in a document that survives relayout: a block and how far into it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Position {
    pub block: usize,
    pub offset: usize,
}

/// A document left behind in the back/forward history.
#[derive(Debug, Clone)]
pub(super) struct Visit {
    /// `None` when the text came from nowhere we could read again, such as a
    /// pipe.
    pub(super) origin: Option<DocumentOrigin>,
    pub(super) base_dir: Option<PathBuf>,
    pub(super) position: Position,
}

/// Where to go once the document has a layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Jump {
    Position(Position),
    Anchor(String),
    Block(usize),
    /// A 1-based line of the source file.
    SourceLine(usize),
}

/// Rendered, or as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum View {
    Rendered,
    Source,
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
}

/// A document as opened, before layout.
pub(super) struct Opened {
    pub(super) body: String,
    pub(super) origin: Option<DocumentOrigin>,
    pub(super) path: Option<PathBuf>,
    pub(super) base_dir: Option<PathBuf>,
}

pub(super) struct TabState {
    pub(super) doc: RenderedDoc,
    pub(super) source: String,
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
        self.view = View::Rendered;
        self.folds.clear();
        self.search = Search::default();
        self.changed.clear();
        self.scroll = 0;
        self.landed = None;
        self.outline_cursor = 0;
        self.fetch = None;
        self.parse(opened.body);
    }

    pub(super) fn here(&self) -> Visit {
        Visit {
            origin: self.origin.clone(),
            base_dir: self.base_dir.clone(),
            position: self.position(),
        }
    }

    /// Leave a way back to `here`, on the way somewhere new.
    pub(super) fn leave(&mut self, here: Visit) {
        self.back.push(here);
        self.forward.clear();
        self.fetch = None;
    }

    /// Take the next step through the history, back or forward.
    pub(super) fn turn(&mut self, back: bool) -> Option<Visit> {
        let here = self.here();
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
        let fallback = self
            .path
            .as_deref()
            .and_then(|path| path.file_name())
            .map_or_else(
                || "untitled".to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
        self.title = sanitize(self.doc.title.as_deref().unwrap_or(&fallback)).into_owned();
        self.words = body.split_whitespace().count();
        self.source = body;
        self.highlighted = None;
        self.invalidate();
    }

    pub(super) fn invalidate(&mut self) {
        self.laid_out_for = None;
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
        let Some(block) = self.layout.block_at(self.scroll) else {
            return Position::default();
        };
        Position {
            block,
            offset: self.scroll - self.layout.blocks[block].start,
        }
    }

    pub(super) fn go_to(&mut self, position: Position) {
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
            Jump::Position(position) => self.go_to(*position),
            Jump::Block(block) => self.go_to_block(*block),
            Jump::Anchor(anchor) => {
                let Some(block) = self.doc.anchor_block(anchor.trim_start_matches('#')) else {
                    return false;
                };
                self.go_to_block(block);
            }
            Jump::SourceLine(line) => {
                let block = self.block_at_source_line(*line);
                self.go_to_block(block);
            }
        }
        true
    }

    /// Bring a block of the rendered document to the top, unfolding whatever
    /// hides it.
    pub(super) fn go_to_block(&mut self, block: usize) {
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
        }
    }

    /// Switch between rendered and source, staying at the same content.
    pub(super) fn toggle_source(&mut self) {
        let line = self.source_line();
        self.landed = None;
        self.jump = Some(match self.view {
            View::Rendered => {
                self.view = View::Source;
                Jump::Position(Position {
                    block: line - 1,
                    offset: 0,
                })
            }
            View::Source => {
                self.view = View::Rendered;
                Jump::SourceLine(line)
            }
        });
        self.invalidate();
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
            View::Source => self.block_at_source_line(self.source_line()),
        }
    }

    /// Index into the outline of the section being read.
    pub(super) fn current_heading(&self) -> Option<usize> {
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
        if let Some(item) = next.and_then(|idx| self.doc.outline.get(idx)) {
            self.go_to_block(item.block_index);
        }
    }

    /// The line an outline entry is drawn on.
    fn outline_line(&self, idx: usize) -> Option<usize> {
        let block = self.doc.outline.get(idx)?.block_index;
        let row = match self.view {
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
        for item in self.doc.outline[..=current].iter().rev() {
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

    /// Search as typed: jump to the first match at or after `from`.
    pub(super) fn search_from(&mut self, from: usize) {
        self.refresh_matches();
        let search = &mut self.search;
        search.current = search
            .matches
            .iter()
            .position(|hit| hit.line() >= from)
            .unwrap_or(0);
        if self.search.matches.is_empty() {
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
        let margin = (self.height / 5).min(4);
        let visible = self.scroll + margin..(self.scroll + self.height).saturating_sub(margin);
        if !visible.contains(&line) {
            self.scroll_to(line.saturating_sub(self.height / 3));
        }
    }

    fn refresh_matches(&mut self) {
        self.search.matches = find(&self.layout.lines, &self.search.query);
        self.search.current = self
            .search
            .current
            .min(self.search.matches.len().saturating_sub(1));
    }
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
