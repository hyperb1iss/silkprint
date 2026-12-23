//! A document as pages: where each one goes in the scroll, what is marked on
//! them, and how they relate to the document's text.
//!
//! A page is known by its index and places on it by points, as the PDF has
//! them, so search hits and selections outlast zooming. Only drawing and the
//! mouse deal in cells.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use crate::render::pages::{self, Figure, Link, PagedDocument, Rect};
use crate::render::terminal::layout::sanitize;
use crate::render::terminal::lines::{LaidOut, Line};
use crate::render::terminal::model::{OutlineItem, RenderedDoc};

use super::files::{Feed, feed};
use super::find::{Match, Stretch};
use super::select::Point;

/// Rows encoded together. Small enough that marking a word is quick, large
/// enough that a page is only a handful of pictures. Sixel draws six rows of
/// pixels at a time, so any other number than a multiple of six leaves gaps.
const BAND: usize = 18;
const _: () = assert!(BAND.is_multiple_of(6));
/// Blank rows between pages.
const GAP: usize = 1;
/// No page is shown narrower than this just to fit it on the screen.
const MIN_COLS: usize = 30;
/// Pages searched at the same time.
const SEARCHERS: usize = 8;
/// A page's height in units of [`Position::offset`](super::tab::Position).
const WHOLE: usize = 1_000_000;

/// A gap between characters on a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Caret {
    page: usize,
    at: usize,
}

/// Selected text: from where the mouse went down to where it is. Either may
/// be several characters, and all of those are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Marked {
    anchor: (Caret, Caret),
    head: (Caret, Caret),
}

impl Marked {
    fn ends(self) -> (Caret, Caret) {
        (
            self.anchor.0.min(self.head.0),
            self.anchor.1.max(self.head.1),
        )
    }
}

/// Where a page goes: a rectangle of cells, and the pixels it fills them with.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Placed {
    pub(super) lines: Range<usize>,
    pub(super) left: usize,
    pub(super) cols: u16,
    pub(super) width: u32,
    /// Pixels per point.
    pub(super) scale: f32,
}

impl Placed {
    /// The bands of this page that overlap `lines`, as rows of the page.
    pub(super) fn bands(&self, lines: &Range<usize>) -> impl Iterator<Item = Range<usize>> + use<> {
        let rows = self.lines.len();
        let from = lines.start.saturating_sub(self.lines.start).min(rows);
        let to = lines.end.saturating_sub(self.lines.start).min(rows);
        (from / BAND..to.div_ceil(BAND)).map(move |band| band * BAND..((band + 1) * BAND).min(rows))
    }
}

/// Matches found so far.
#[derive(Default)]
struct Hits {
    query: String,
    feed: Option<Feed<(usize, Vec<pages::Match>)>>,
    found: BTreeMap<usize, Vec<pages::Match>>,
}

#[derive(Clone, Copy)]
enum Depth {
    Known(f32),
    Guess(f32),
}

pub(super) struct Sheets {
    pub(super) doc: PagedDocument,
    /// Tells this document's pictures from any other's.
    pub(super) id: u64,
    /// Identifies the text and theme a preview was made from. `None` for a
    /// document that came as pages.
    pub(super) made_from: Option<u64>,
    /// Pictures the text refers to, once it has been read.
    pub(super) figures: Arc<[Figure]>,
    pub(super) outline: Vec<OutlineItem>,
    /// How far down its page each outline entry points, from 0 to 1. Where
    /// that's a guess, the title is looked up on the page when it matters.
    depths: Vec<Cell<Depth>>,
    /// Lines of the text and the places in the pages they are at, both rising.
    ruler: Vec<(f64, f64)>,
    placed: Vec<Placed>,
    cell: (u32, u32),
    hits: Hits,
    pub(super) marked: Option<Marked>,
}

impl Sheets {
    pub(super) fn new(doc: PagedDocument, made_from: Option<u64>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (outline, depths) = doc
            .outline()
            .iter()
            .map(|entry| {
                let item = OutlineItem {
                    level: entry.level.saturating_add(1),
                    title: sanitize(&entry.title).trim().to_string(),
                    anchor: String::new(),
                    block_index: entry.page,
                };
                let height = doc.page_size(entry.page).1.max(1.0);
                let depth = entry.y.map_or(0.0, |y| (y / height).clamp(0.0, 1.0));
                (item, Cell::new(Depth::Known(depth)))
            })
            .unzip();
        Self {
            doc,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            made_from,
            figures: Arc::from([]),
            outline,
            depths,
            ruler: Vec::new(),
            placed: Vec::new(),
            cell: (1, 1),
            hits: Hits::default(),
            marked: None,
        }
    }

    pub(super) fn page_count(&self) -> usize {
        self.doc.page_count()
    }

    // ─── Layout ──────────────────────────────────────────────────

    /// Lay the pages out below each other, `measure` columns wide if there is
    /// room.
    pub(super) fn lay_out(
        &mut self,
        width: usize,
        height: usize,
        measure: usize,
        cell: (u32, u32),
    ) -> LaidOut {
        self.cell = cell;
        self.placed.clear();
        let mut top = 0;
        for page in 0..self.page_count() {
            let (w, h) = self.doc.page_size(page);
            let (w, h) = if w > 0.0 && h > 0.0 {
                (w, h)
            } else {
                (1.0, 1.0)
            };
            let mut cols = measure.min(width).max(1);
            // Slides are made to be seen whole.
            if w > h {
                let across = float(height.saturating_sub(1) * from_px(cell.1)) * w / h;
                let whole = count(across / pixels(cell.0));
                cols = cols.min(whole.max(MIN_COLS));
            }
            let cols = u16::try_from(cols).unwrap_or(u16::MAX);
            let width_px = u32::from(cols) * cell.0;
            let scale = pixels(width_px) / w;
            let rows = count((h * scale / pixels(cell.1)).ceil()).clamp(1, usize::from(u16::MAX));
            self.placed.push(Placed {
                lines: top..top + rows,
                left: (width - usize::from(cols).min(width)) / 2,
                cols,
                width: width_px,
                scale,
            });
            top += rows + GAP;
        }
        LaidOut {
            lines: vec![Line::blank(); top.saturating_sub(GAP)],
            blocks: self.placed.iter().map(|page| page.lines.clone()).collect(),
            ..LaidOut::default()
        }
    }

    pub(super) fn placed(&self, page: usize) -> Option<&Placed> {
        self.placed.get(page)
    }

    /// The pages that show up in `lines`.
    pub(super) fn pages_in(&self, lines: &Range<usize>) -> Range<usize> {
        let from = self
            .placed
            .partition_point(|page| page.lines.end <= lines.start);
        let to = self
            .placed
            .partition_point(|page| page.lines.start < lines.end);
        from..to.max(from)
    }

    /// The page at `line`, or the one above if that is between two.
    pub(super) fn page_at(&self, line: usize) -> usize {
        self.placed
            .partition_point(|page| page.lines.start <= line)
            .saturating_sub(1)
    }

    /// How far into its page `line` is, in [`WHOLE`]s.
    pub(super) fn share_of(&self, line: usize) -> (usize, usize) {
        let page = self.page_at(line);
        let share = self.placed.get(page).map_or(0, |placed| {
            (line - placed.lines.start) * WHOLE / placed.lines.len().max(1)
        });
        (page, share)
    }

    pub(super) fn line_of_share(&self, page: usize, share: usize) -> Option<usize> {
        let placed = self.placed.get(page)?;
        let row = share.saturating_mul(placed.lines.len()).div_ceil(WHOLE);
        Some(placed.lines.start + row.min(placed.lines.len()))
    }

    /// The line at a distance from the top of a page.
    pub(super) fn line_at(&self, page: usize, y: f32) -> Option<usize> {
        let placed = self.placed.get(page)?;
        let row = count(y * placed.scale / pixels(self.cell.1));
        Some(placed.lines.start + row.min(placed.lines.len().saturating_sub(1)))
    }

    pub(super) fn entry_line(&self, entry: usize) -> Option<usize> {
        let page = self.outline.get(entry)?.block_index;
        self.line_at(page, self.depth(entry)? * self.doc.page_size(page).1)
    }

    /// About where an outline entry is, without looking for it on its page.
    pub(super) fn rough_line(&self, entry: usize) -> Option<usize> {
        let page = self.outline.get(entry)?.block_index;
        let (Depth::Known(depth) | Depth::Guess(depth)) = self.depths.get(entry)?.get();
        self.line_at(page, depth.clamp(0.0, 1.0) * self.doc.page_size(page).1)
    }

    #[cfg(test)]
    pub(super) fn guesses(&self) -> usize {
        let is_guess = |depth: &&Cell<Depth>| matches!(depth.get(), Depth::Guess(_));
        self.depths.iter().filter(is_guess).count()
    }

    fn depth(&self, entry: usize) -> Option<f32> {
        let depth = self.depths.get(entry)?;
        let guess = match depth.get() {
            Depth::Known(depth) => return Some(depth),
            Depth::Guess(guess) => guess,
        };
        let item = self.outline.get(entry)?;
        let height = self.doc.page_size(item.block_index).1.max(1.0);
        let hits = self.doc.text(item.block_index).search(&item.title);
        let title = hits.iter().find_map(|hit| hit.rects.first());
        let found = title.map_or(guess, |rect| rect.y0 / height).clamp(0.0, 1.0);
        depth.set(Depth::Known(found));
        Some(found)
    }

    /// The outline entry being read when `top` is the first line on screen:
    /// one that starts in the lines `below` it, or else the last one before.
    pub(super) fn entry_near(&self, top: usize, below: usize) -> Option<usize> {
        let mut before = None;
        for (entry, item) in self.outline.iter().enumerate() {
            let page = &self.placed.get(item.block_index)?.lines;
            if page.end <= top {
                before = Some(entry);
                continue;
            }
            if page.start > top + below {
                break;
            }
            let start = self.entry_line(entry)?;
            if start > top + below {
                break;
            }
            before = Some(entry);
            if start >= top {
                break;
            }
        }
        before
    }

    /// Without a table of contents, use the headings found in the text.
    pub(super) fn borrow_outline(&mut self, text: &RenderedDoc) {
        if !self.outline.is_empty() {
            return;
        }
        for heading in &text.outline {
            let Some(line) = text.source_lines.get(heading.block_index) else {
                continue;
            };
            let (page, share) = self.place_of_line(*line);
            let guess = narrow(real(share) / real(WHOLE));
            self.outline.push(OutlineItem {
                block_index: page,
                ..heading.clone()
            });
            self.depths.push(Cell::new(Depth::Guess(guess)));
        }
    }

    /// The point on a page under a cell, or the closest one if there is no
    /// page there.
    fn point_at(&self, cell: Point) -> Option<(usize, pages::Point)> {
        let page = self.page_at(cell.line);
        let placed = self.placed.get(page)?;
        let x = (float(cell.col) - float(placed.left) + 0.5) * pixels(self.cell.0);
        let y = (float(cell.line - placed.lines.start) + 0.5) * pixels(self.cell.1);
        Some((page, pages::Point::new(x / placed.scale, y / placed.scale)))
    }

    /// The cells an area of a page covers.
    pub(super) fn cells(&self, page: usize, rect: &Rect) -> Option<Stretch> {
        let placed = self.placed.get(page)?;
        let col = |x: f32| x * placed.scale / pixels(self.cell.0);
        let start = placed.left + count(col(rect.x0));
        let end = placed.left + count(col(rect.x1).ceil());
        Some(Stretch {
            line: self.line_at(page, f32::midpoint(rect.y0, rect.y1))?,
            start,
            end: end.max(start + 1),
        })
    }

    // ─── Links ───────────────────────────────────────────────────

    pub(super) fn link(&self, page: usize, index: usize) -> Option<Link> {
        self.doc.links(page).get(index).cloned()
    }

    pub(super) fn link_at(&self, cell: Point) -> Option<(usize, usize)> {
        let (page, point) = self.point_at(cell)?;
        let links = self.doc.links(page);
        let exact = links.iter().position(|link| link.rect.contains(point));
        // A cell is coarse next to a superscript, so let its edges count.
        let near = || {
            let placed = self.placed.get(page)?;
            let (dx, dy) = (
                pixels(self.cell.0) / placed.scale / 2.0,
                pixels(self.cell.1) / placed.scale / 2.0,
            );
            let area = Rect::new(point.x - dx, point.y - dy, point.x + dx, point.y + dy);
            links
                .iter()
                .position(|link| link.rect.intersect(&area).is_some())
        };
        Some((page, exact.or_else(near)?))
    }

    /// Links in `lines`, and the cell each one starts at. One that wraps
    /// counts once.
    pub(super) fn links_in(&self, lines: &Range<usize>) -> Vec<((usize, usize), Point)> {
        let mut out: Vec<((usize, usize), Point)> = Vec::new();
        for page in self.pages_in(lines) {
            let mut before = None;
            for (index, link) in self.doc.links(page).iter().enumerate() {
                let Some(cells) = self.cells(page, &link.rect) else {
                    continue;
                };
                if !lines.contains(&cells.line) {
                    continue;
                }
                if before.as_ref() != Some(&link.target) {
                    let at = Point {
                        line: cells.line,
                        col: cells.start,
                    };
                    out.push(((page, index), at));
                }
                before = Some(link.target.clone());
            }
        }
        out
    }

    /// The first lines of what a link within the document leads to, such as an
    /// entry of the bibliography.
    pub(super) fn excerpt(&self, page: usize, x: Option<f32>, y: f32) -> Option<String> {
        const CHARS: usize = 400;
        let text = self.doc.text(page);
        let target = text
            .lines()
            .filter(|line| {
                let rect = line.rect();
                // Destinations sit a little above the text they are for.
                f32::midpoint(rect.y0, rect.y1) > y && x.is_none_or(|x| rect.x1 > x)
            })
            .min_by(|a, b| {
                // The nearest line below, in the column of the link if it says.
                let away = |line: &pages::Line<'_>| {
                    let rect = line.rect();
                    let aside = x.map_or(0.0, |x| (rect.x0 - x).max(0.0));
                    rect.y0 - y + aside
                };
                away(a).total_cmp(&away(b))
            })?;
        let rect = target.rect();
        let middle = pages::Point::new(
            f32::midpoint(rect.x0, rect.x1),
            f32::midpoint(rect.y0, rect.y1),
        );
        let start = text.caret(pages::Point::new(rect.x0, middle.y))?;
        let paragraph = text.paragraph_at(middle)?;
        let excerpt = text.select(start.max(paragraph.start)..paragraph.end).text;
        let mut short: String = excerpt.chars().take(CHARS).collect();
        if short.len() < excerpt.len() {
            short.truncate(short.trim_end().len());
            short.push('\u{2026}');
        }
        Some(sanitize(&short).into_owned())
    }

    // ─── Search ──────────────────────────────────────────────────

    pub(super) fn searching(&self) -> bool {
        self.hits.feed.is_some()
    }

    /// Look for `query` in the background, starting on the page at `from`.
    pub(super) fn search(&mut self, query: &str, from: usize) {
        if self.hits.query == query {
            return;
        }
        self.hits = Hits {
            query: query.to_string(),
            ..Hits::default()
        };
        if query.is_empty() {
            return;
        }
        let (doc, query, first) = (self.doc.clone(), query.to_string(), self.page_at(from));
        self.hits.feed = Some(feed(move |tx, stop| {
            let order: Vec<usize> = (first..doc.page_count()).chain(0..first).collect();
            for batch in order.chunks(SEARCHERS) {
                let found: Vec<_> = std::thread::scope(|scope| {
                    let searches: Vec<_> = batch
                        .iter()
                        .map(|page| scope.spawn(|| (*page, doc.text(*page).search(&query))))
                        .collect();
                    searches
                        .into_iter()
                        .filter_map(|search| search.join().ok())
                        .collect()
                });
                for hits in found.into_iter().filter(|(_, hits)| !hits.is_empty()) {
                    if tx.send(hits).is_err() {
                        return;
                    }
                }
                if stop.load(Ordering::Relaxed) {
                    return;
                }
            }
        }));
    }

    /// Take in what the search found since, waiting up to `patience` if that's
    /// nothing yet. Returns the pages with new hits and how many, or `None` if
    /// nothing changed.
    pub(super) fn poll_search(&mut self, mut patience: Duration) -> Option<Vec<(usize, usize)>> {
        let feed = self.hits.feed.as_ref()?;
        let mut arrived = Vec::new();
        let done = loop {
            match feed.results.recv_timeout(std::mem::take(&mut patience)) {
                Ok((page, hits)) => {
                    arrived.push((page, hits.len()));
                    self.hits.found.insert(page, hits);
                }
                Err(RecvTimeoutError::Timeout) => break false,
                Err(RecvTimeoutError::Disconnected) => break true,
            }
        };
        if done {
            self.hits.feed = None;
        }
        (done || !arrived.is_empty()).then_some(arrived)
    }

    /// Every hit so far as the cells it covers, in reading order.
    pub(super) fn matches(&self) -> Vec<Match> {
        self.hits
            .found
            .iter()
            .flat_map(|(page, hits)| hits.iter().map(move |hit| (*page, hit)))
            .map(|(page, hit)| Match {
                stretches: hit
                    .rects
                    .iter()
                    .filter_map(|rect| self.cells(page, rect))
                    .collect(),
            })
            .collect()
    }

    /// The hits on a page, and the number of the first one.
    pub(super) fn hits_on(&self, page: usize) -> (usize, &[pages::Match]) {
        let before = self.hits.found.range(..page).map(|(_, hits)| hits.len());
        let hits = self.hits.found.get(&page).map_or(&[][..], Vec::as_slice);
        (before.sum(), hits)
    }

    // ─── Selection ───────────────────────────────────────────────

    /// The characters under a cell.
    fn spot_at(&self, cell: Point) -> Option<(Caret, Caret)> {
        let (page, point) = self.point_at(cell)?;
        let half = pixels(self.cell.0) / self.placed.get(page)?.scale / 2.0;
        let text = self.doc.text(page);
        let caret = |x: f32| {
            let at = text.caret(pages::Point::new(x, point.y))?;
            Some(Caret { page, at })
        };
        let (left, right) = (caret(point.x - half)?, caret(point.x + half)?);
        Some((left.min(right), left.max(right)))
    }

    /// Select from one cell to another.
    pub(super) fn drag(&mut self, from: Point, to: Point) {
        let anchor = match self.marked {
            Some(marked) => Some(marked.anchor),
            None => self.spot_at(from),
        };
        if let (Some(anchor), Some(head)) = (anchor, self.spot_at(to)) {
            self.marked = Some(Marked { anchor, head });
        }
    }

    pub(super) fn mark_word(&mut self, cell: Point) {
        self.mark(cell, pages::PageText::word_at);
    }

    pub(super) fn mark_paragraph(&mut self, cell: Point) {
        self.mark(cell, pages::PageText::paragraph_at);
    }

    fn mark(
        &mut self,
        cell: Point,
        find: impl Fn(&pages::PageText, pages::Point) -> Option<Range<usize>>,
    ) {
        self.marked = self.point_at(cell).and_then(|(page, point)| {
            let text = self.doc.text(page);
            // A cell may show just the edge of a line.
            let quarter = pixels(self.cell.1) / self.placed.get(page)?.scale / 4.0;
            let range = [0.0, -quarter, quarter]
                .into_iter()
                .find_map(|dy| find(&text, pages::Point::new(point.x, point.y + dy)))?;
            let caret = |at| Caret { page, at };
            let spot = (caret(range.start), caret(range.end));
            Some(Marked {
                anchor: spot,
                head: spot,
            })
        });
    }

    /// The selected characters of a page.
    fn marked_on(&self, page: usize) -> Option<Range<usize>> {
        let (from, to) = self.marked?.ends();
        if !(from.page..=to.page).contains(&page) {
            return None;
        }
        let start = if page == from.page { from.at } else { 0 };
        let end = if page == to.page { to.at } else { usize::MAX };
        Some(start..end)
    }

    pub(super) fn marked_areas(&self, page: usize) -> Vec<Rect> {
        self.marked_on(page)
            .map(|range| self.doc.text(page).select(range).rects)
            .unwrap_or_default()
    }

    pub(super) fn marked_text(&self) -> String {
        let Some(marked) = self.marked else {
            return String::new();
        };
        let (from, to) = marked.ends();
        let parts: Vec<String> = (from.page..=to.page)
            .filter_map(|page| Some(self.doc.text(page).select(self.marked_on(page)?).text))
            .filter(|text| !text.is_empty())
            .collect();
        parts.join("\n")
    }

    // ─── Pages and text ──────────────────────────────────────────

    /// Line up the pages with the text they were read into.
    pub(super) fn align_with_lines(&mut self, page_lines: &[usize], last_line: usize) {
        let starts = page_lines.iter().copied().zip(0..);
        let end = (last_line + 1, self.page_count());
        self.ruler = rising(
            starts
                .chain([end])
                .map(|(line, page)| (real(line), real(page))),
        );
    }

    /// Line up a preview with the text it was made from, by its headings.
    pub(super) fn align_with_headings(&mut self, doc: &RenderedDoc, last_line: usize) {
        let letters =
            |title: &str| -> String { title.chars().filter(|c| c.is_alphanumeric()).collect() };
        let mut entries = self.outline.iter().zip(0..);
        let mut points = vec![(1.0, 0.0)];
        for heading in &doc.outline {
            let title = letters(&heading.title);
            let mut ahead = entries.clone();
            let found = ahead.find(|(entry, _)| letters(&entry.title) == title);
            if let (Some((entry, number)), Some(line)) =
                (found, doc.source_lines.get(heading.block_index))
            {
                let depth = f64::from(self.depth(number).unwrap_or(0.0));
                points.push((real(*line), real(entry.block_index) + depth));
                entries = ahead;
            }
        }
        points.push((real(last_line + 1), real(self.page_count())));
        self.ruler = rising(points.into_iter());
    }

    /// The 1-based line of the text that is at a place in the pages.
    pub(super) fn text_line(&self, page: usize, share: usize) -> usize {
        let place = real(page) + real(share) / real(WHOLE);
        let line = interpolate(self.ruler.iter().map(|(line, page)| (*page, *line)), place);
        whole(line).max(1)
    }

    /// The page and share of it where a line of the text is.
    pub(super) fn place_of_line(&self, line: usize) -> (usize, usize) {
        let place = interpolate(self.ruler.iter().copied(), real(line)).max(0.0);
        let page = whole(place).min(self.page_count() - 1);
        (page, whole((place - real(page)) * real(WHOLE)).min(WHOLE))
    }
}

/// Drop points that go back, so there's one answer either way.
fn rising(points: impl Iterator<Item = (f64, f64)>) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (line, page) in points {
        if out.last().is_none_or(|last| line > last.0 && page > last.1) {
            out.push((line, page));
        }
    }
    out
}

/// Read a value off a line through rising points, level beyond either end.
fn interpolate(points: impl Iterator<Item = (f64, f64)>, at: f64) -> f64 {
    let mut before: Option<(f64, f64)> = None;
    for (x, y) in points {
        if (x - at).abs() < 1e-9 {
            return y;
        }
        if x > at {
            return before.map_or(y, |(x0, y0)| y0 + (y - y0) * (at - x0) / (x - x0));
        }
        before = Some((x, y));
    }
    before.map_or(0.0, |(_, y)| y)
}

#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
mod cast {
    pub(super) fn float(value: usize) -> f32 {
        value as f32
    }

    pub(super) fn pixels(value: u32) -> f32 {
        value as f32
    }

    pub(super) fn from_px(value: u32) -> usize {
        value as usize
    }

    /// Rounds down, and anything below zero to zero.
    pub(super) fn count(value: f32) -> usize {
        value as usize
    }

    pub(super) fn real(value: usize) -> f64 {
        value as f64
    }

    pub(super) fn narrow(value: f64) -> f32 {
        value as f32
    }

    /// Rounds down, and anything below zero to zero.
    pub(super) fn whole(value: f64) -> usize {
        value as usize
    }
}
use cast::{count, float, from_px, narrow, pixels, real, whole};
