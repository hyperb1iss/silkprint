//! Drawing: the page, and the chrome around it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use ratatui::Frame;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::{Position as Cell, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Clear, Widget as _};

use crate::render::pages::{Highlight, Paper, Rect as PageRect};
use crate::render::terminal::ansi::{rgb_to_16, rgb_to_256};
use crate::render::terminal::caps::ColorTier;
use crate::render::terminal::layout::{display_width, sanitize};
use crate::render::terminal::lines::{FigureSource, Line};
use crate::render::terminal::model::{AlertKind, LinkTarget, Rgb};
use crate::render::terminal::palette::readable;

use super::actions::{ACTIONS, key_label};
use super::figures::{Part, Sheet, Slot};
use super::find::Stretch;
use super::finder::{Finder, Item, Kind, Row};
use super::placeholders::Placeholders;
use super::select::Selection;
use super::sheets::{Placed, Sheets};
use super::tab::{Destination, LinkRef, View};
use super::text::truncate_plain;
use super::{App, Side};

/// Below this the sidebar would squeeze the text, so it only shows on demand.
const MIN_WIDTH_FOR_SIDE: u16 = 84;
const SIDE_WIDTH: Range<u16> = 24..38;
const TAB_WIDTH: usize = 28;
const WORDS_PER_MINUTE: usize = 230;
/// Between breadcrumbs.
const BETWEEN: &str = " \u{203a} ";
/// Help sheet: width of the keys, and of keys plus label.
const KEYS: u16 = 16;
const COLUMN: u16 = KEYS + 40;

impl App {
    pub(super) fn draw(&mut self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.width < 4 || area.height < 3 {
            return;
        }
        let buf = frame.buffer_mut();
        buf.set_style(area, self.chrome.style("page"));

        let status = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        let mut rest = Rect::new(area.x, area.y, area.width, area.height - 1);
        self.areas.tabs.clear();
        if self.tabs.len() > 1 && rest.height > 2 {
            let row = Rect { height: 1, ..rest };
            rest = Rect::new(rest.x, rest.y + 1, rest.width, rest.height - 1);
            self.draw_tabs(row, buf);
        }
        let side = self.side_width(rest.width).map(|width| {
            let side = Rect { width, ..rest };
            rest = Rect::new(rest.x + width, rest.y, rest.width - width, rest.height);
            side
        });
        // The scrollbar's column is always set aside, so text never shifts
        // when a document grows past one screen.
        self.areas.bar = Rect::new(rest.right() - 1, rest.y, 1, rest.height);
        self.areas.page = Rect::new(rest.x, rest.y, rest.width - 1, rest.height);
        self.areas.side = side;

        self.ensure_layout(self.areas.page.width, self.areas.page.height);
        self.draw_page(buf);
        self.draw_scrollbar(buf);
        self.areas.side_heads.clear();
        self.areas.side_rows = Rect::default();
        if let Some(side) = side {
            self.draw_side(side, buf);
        }
        let mut cursor = self.draw_status(status, buf);

        if self.hints.is_some() {
            self.draw_hints(buf);
        } else if self.help.is_some() {
            self.draw_help(area, buf);
        } else {
            self.draw_note(buf);
        }
        if let Some(mut finder) = self.finder.take() {
            cursor = Some(self.draw_finder(&mut finder, area, buf));
            self.finder = Some(finder);
        }
        skip_emoji_tails(frame.buffer_mut());
        limit_colors(frame.buffer_mut(), self.colors);
        self.placeholders.finish(frame.buffer_mut());
        if let Some(cursor) = cursor {
            frame.set_cursor_position(cursor);
        }
    }

    // ─── Page ────────────────────────────────────────────────────

    fn draw_page(&mut self, buf: &mut Buffer) {
        let page = self.areas.page;
        let tab = &self.tabs[self.active];
        let base = self.chrome.style("page");
        let top = tab.scroll;
        if tab.view == View::Pages && self.figures.shows_pages() {
            self.draw_sheets(buf);
            return;
        }
        if tab.source.trim().is_empty() && !self.is_streaming() && page.height > 2 {
            let hint = if tab.is_making() {
                "reading\u{2026}"
            } else if tab.came_as_pages() {
                "this PDF has no text, only pictures of it"
            } else {
                "nothing to read yet. ^p opens a file"
            };
            let width = small(display_width(hint)).min(page.width);
            let at = centered(page, width, 1);
            buf.set_stringn(
                at.x,
                at.y,
                hint,
                usize::from(width),
                self.chrome.style("page.muted"),
            );
            return;
        }
        let lines = tab.layout.lines.iter().enumerate().skip(top);
        for ((idx, line), y) in lines.zip(page.top()..page.bottom()) {
            draw_line(line, Cell::new(page.x, y), page.width, base, buf);
            if let Some(selected) = self.selection.and_then(|s| s.on_line(idx, line)) {
                paint(selected, page, top, self.chrome.style("selection"), buf);
            }
        }
        self.draw_matches(buf);
        self.draw_changed(buf);
        self.draw_hover(buf);
        self.draw_figures(buf);
    }

    fn draw_matches(&self, buf: &mut Buffer) {
        let tab = self.tab();
        let search = &tab.search;
        let first = search
            .matches
            .partition_point(|hit| hit.line() + 1 < tab.scroll);
        let bottom = tab.scroll + tab.height;
        for (idx, hit) in search.matches.iter().enumerate().skip(first) {
            if hit.line() >= bottom {
                break;
            }
            let name = if idx == search.current {
                "match.current"
            } else {
                "match"
            };
            for stretch in &hit.stretches {
                paint(
                    *stretch,
                    self.areas.page,
                    tab.scroll,
                    self.chrome.style(name),
                    buf,
                );
            }
        }
    }

    /// A bar beside every block the last reload changed.
    fn draw_changed(&self, buf: &mut Buffer) {
        let tab = self.tab();
        if tab.changed.is_empty() || tab.view != View::Rendered {
            return;
        }
        let page = self.areas.page;
        let style = self.chrome.style("changed");
        for idx in &tab.changed {
            let Some(range) = tab.layout.blocks.get(*idx) else {
                continue;
            };
            for line in range.clone() {
                let Some(y) = row_of(line, tab.scroll, page) else {
                    continue;
                };
                let margin = tab.layout.lines[line].runs.first().map_or(0, |run| {
                    let blank = run.decor && run.text.trim().is_empty();
                    if blank { run.width() } else { 0 }
                });
                let x = page.x + small(margin.saturating_sub(2));
                buf.set_string(x, y, self.glyphs.quote_bar(), style);
            }
        }
    }

    fn draw_hover(&self, buf: &mut Buffer) {
        let Some(hover) = &self.hover else { return };
        let tab = self.tab();
        let Some(line) = tab.layout.lines.get(hover.line) else {
            return;
        };
        let mut col = 0;
        for run in &line.runs {
            let end = col + run.width();
            if run.link.map(LinkRef::Text) == Some(hover.link) {
                let stretch = Stretch {
                    line: hover.line,
                    start: col,
                    end,
                };
                let style = self.chrome.style("link.hover");
                paint(stretch, self.areas.page, tab.scroll, style, buf);
            }
            col = end;
        }
    }

    fn draw_figures(&mut self, buf: &mut Buffer) {
        let page = self.areas.page;
        let tab = &self.tabs[self.active];
        self.figures.begin_frame();
        // What's on screen first, then a screen either way so scrolling finds
        // its images ready.
        let screen = tab.scroll..tab.scroll + tab.height;
        let near = screen.start.saturating_sub(tab.height)..screen.end + tab.height;
        let mut placed: Vec<(Slot, usize, Rect, u16)> = Vec::new();
        let mut upcoming = Vec::new();
        let mut unloaded = Vec::new();
        for idx in near {
            let Some(line) = tab.layout.lines.get(idx) else {
                break;
            };
            for (id, row, left) in line.figures() {
                let figure = &tab.layout.figures[id];
                let slot = Slot {
                    key: tab.figure_keys[id],
                    cols: figure.cols,
                    rows: figure.rows,
                    page: self.skin.palette.page,
                    part: Part::Whole,
                };
                if matches!(figure.source, FigureSource::Heading { .. }) {
                    let top = idx - usize::from(row);
                    if self.reads_as_text(top..top + usize::from(figure.rows)) {
                        continue;
                    }
                    if self.figures.untouched(slot) {
                        unloaded.push((slot.key, figure.source.clone()));
                    }
                }
                if !screen.contains(&idx) {
                    upcoming.push(slot);
                } else if !placed.iter().any(|(_, seen, ..)| *seen == id) {
                    self.figures.want(slot);
                    let left = small(left).min(page.width);
                    let area = Rect {
                        x: page.x + left,
                        y: page.y + small(idx - tab.scroll),
                        width: page.width - left,
                        ..page
                    };
                    placed.push((slot, id, area, row));
                }
            }
        }
        for slot in upcoming {
            self.figures.want(slot);
        }
        if !unloaded.is_empty() {
            let context = self.figure_context();
            self.figures.load(unloaded, &context);
        }
        self.figures.end_frame();
        if std::mem::take(&mut self.recolored) {
            let shown: Vec<_> = placed.iter().map(|(slot, ..)| *slot).collect();
            self.figures.hold_for(&shown, self.page_patience);
        }
        for (slot, _, area, above) in placed {
            if let Some(picture) = self.figures.protocol(slot) {
                let area = area.intersection(page);
                self.placeholders.draw(picture, area, above, buf);
            }
        }
    }

    /// The colors a document's pages are drawn in.
    pub(super) fn paper(&self, sheets: &Sheets) -> Paper {
        // A preview is in the theme's colors already.
        if sheets.made_from.is_some() || self.original_colors {
            return Paper::Original;
        }
        Paper::Night {
            background: to_image(self.skin.palette.page),
            foreground: to_image(self.skin.palette.text),
        }
    }

    /// Draw the pages on screen, and get the ones around them ready.
    fn draw_sheets(&mut self, buf: &mut Buffer) {
        let page = self.areas.page;
        let tab = &self.tabs[self.active];
        let Some(sheets) = &tab.sheets else { return };
        self.figures.begin_frame();
        let palette = &self.skin.palette;
        let paper = self.paper(sheets);
        let blank = if tab.came_as_pages() && paper == Paper::Original {
            Rgb(255, 255, 255)
        } else {
            palette.page
        };

        let screen = tab.scroll..tab.scroll + tab.height;
        let near = screen.start.saturating_sub(tab.height)..screen.end + tab.height;
        let mut here = Vec::new();
        let mut upcoming = Vec::new();
        for idx in sheets.pages_in(&near) {
            let Some(placed) = sheets.placed(idx) else {
                continue;
            };
            let sheet = Sheet {
                doc: sheets.doc.clone(),
                id: sheets.id,
                page: idx,
                width: placed.width,
                paper,
            };
            let marks = self.marks_on(idx, placed);
            for rows in placed.bands(&near) {
                let top = placed.lines.start + rows.start;
                let lines = top..top + rows.len();
                let (marks, marks_key) = marks_within(&marks, &rows, self.figures.cell().1);
                let slot = Slot {
                    key: sheet.key(),
                    cols: placed.cols,
                    rows: small(rows.len()),
                    page: palette.page,
                    part: Part::Band {
                        row: small(rows.start),
                        marks: marks_key,
                    },
                };
                let shown = lines.start < screen.end && lines.end > screen.start;
                let at = (small(placed.left), top);
                let list = if shown { &mut here } else { &mut upcoming };
                list.push((slot, sheet.clone(), marks, at));
            }
        }
        let keys: Vec<_> = here.iter().map(|(slot, ..)| slot.key).collect();
        let shown: Vec<_> = here.iter().map(|(slot, ..)| *slot).collect();
        let mut placed = Vec::new();
        for (slot, sheet, marks, at) in here.into_iter().chain(upcoming) {
            if keys.contains(&slot.key) {
                placed.push((slot, at));
            }
            self.figures.want_band(slot, sheet, marks);
        }
        self.figures.retain_used(&keys);
        self.figures.end_frame();
        self.recolored = false;
        if !self.figures.shows_any(&shown) {
            let start = Instant::now();
            self.figures.hold_for(&shown, self.page_patience);
            // A glide begins once there's something to move.
            if let Some(glide) = &mut self.glide {
                glide.start += start.elapsed();
            }
        }

        if blank == palette.page {
            self.draw_page_edges(&screen, buf);
        }
        let mut explained = None;
        for (slot, (left, top)) in placed {
            let from = top.max(screen.start);
            let to = (top + usize::from(slot.rows)).min(screen.end);
            if from >= to || left >= page.width {
                continue;
            }
            let area = Rect::new(
                page.x + left,
                page.y + small(from - screen.start),
                slot.cols.min(page.width - left),
                small(to - from),
            );
            if let Some(picture) = self.figures.protocol(slot) {
                let above = small(from - top);
                self.placeholders.draw(picture, area, above, buf);
                continue;
            }
            buf.set_style(area, Style::new().bg(to_color(blank)));
            if let Some(reason) = self.figures.failure(slot.key)
                && explained.replace(slot.key) != Some(slot.key)
            {
                let style = Style::new()
                    .fg(to_color(readable(palette.muted, blank)))
                    .bg(to_color(blank));
                let text = truncate_plain(reason, usize::from(area.width.saturating_sub(4)));
                buf.set_string(area.x + 2, area.y, text, style);
            }
        }
    }

    /// Where the paper is the color of the screen, only this shows where a page
    /// ends.
    fn draw_page_edges(&self, screen: &Range<usize>, buf: &mut Buffer) {
        let page = self.areas.page;
        let Some(sheets) = &self.tab().sheets else {
            return;
        };
        for idx in sheets.pages_in(screen).filter(|idx| *idx > 0) {
            let Some(placed) = sheets.placed(idx) else {
                continue;
            };
            if let Some(y) = row_of(placed.lines.start - 1, screen.start, page) {
                let edge = "\u{2500}".repeat(usize::from(placed.cols));
                let x = page.x + small(placed.left);
                buf.set_string(x, y, edge, self.chrome.style("bar.track"));
            }
        }
    }

    /// Everything to highlight on a page, in pixels.
    fn marks_on(&self, page: usize, placed: &Placed) -> Vec<Highlight> {
        const FAINT: u8 = 90;
        const STRONG: u8 = 215;
        let tab = self.tab();
        let Some(sheets) = &tab.sheets else {
            return Vec::new();
        };
        let palette = &self.skin.palette;
        let found = palette.alert(AlertKind::Warning);
        let mut marks = Vec::new();
        let mut mark = |rect: &PageRect, Rgb(r, g, b): Rgb, alpha: u8| {
            let scale = placed.scale;
            marks.push(Highlight {
                rect: PageRect::new(
                    rect.x0 * scale,
                    rect.y0 * scale,
                    rect.x1 * scale,
                    rect.y1 * scale,
                ),
                color: image::Rgba([r, g, b, alpha]),
            });
        };
        let (first, hits) = sheets.hits_on(page);
        for (idx, hit) in (first..).zip(hits) {
            let current = idx == tab.search.current;
            for rect in &hit.rects {
                mark(rect, found, if current { STRONG } else { FAINT });
            }
        }
        for rect in sheets.marked_areas(page) {
            mark(&rect, palette.accent, FAINT);
        }
        if let Some(LinkRef::Page { page: on, index }) = self.hover.as_ref().map(|h| h.link)
            && on == page
            && let Some(link) = sheets.link(page, index)
        {
            mark(&link.rect, palette.accent, FAINT);
        }
        marks
    }

    /// Whether the text under a title is in use, so the picture must not cover
    /// it.
    fn reads_as_text(&self, lines: Range<usize>) -> bool {
        let matches = &self.tab().search.matches;
        let next = matches.partition_point(|hit| hit.line() < lines.start);
        let selected = |selection: Selection| {
            let (a, b) = (selection.anchor.line, selection.head.line);
            a.min(b) < lines.end && a.max(b) >= lines.start
        };
        matches.get(next).is_some_and(|hit| hit.line() < lines.end)
            || self.selection.is_some_and(selected)
    }

    fn draw_scrollbar(&self, buf: &mut Buffer) {
        let Rect { x, y, height, .. } = self.areas.bar;
        let tab = self.tab();
        let (rows, lines) = (usize::from(height), tab.layout.lines.len());
        if tab.max_scroll() == 0 || rows < 3 {
            return;
        }
        let thumb = (rows * rows / lines).max(2);
        let start = tab.scroll * (rows - thumb) / tab.max_scroll();
        let row_of = |line: usize| line * rows / lines;
        let mut marks = vec![("bar.track", "\u{2595}"); rows];
        let entries = tab.outline().iter().enumerate();
        for (idx, _) in entries.filter(|(_, item)| item.level <= 2) {
            if tab.view != View::Source
                && let Some(line) = tab.rough_outline_line(idx)
            {
                marks[row_of(line).min(rows - 1)] = ("bar.heading", "\u{2590}");
            }
        }
        for mark in &mut marks[start..(start + thumb).min(rows)] {
            *mark = ("bar.thumb", "\u{2590}");
        }
        for hit in &tab.search.matches {
            marks[row_of(hit.line()).min(rows - 1)] = ("bar.match", "\u{2590}");
        }
        for ((name, glyph), y) in marks.into_iter().zip(y..) {
            buf.set_string(x, y, glyph, self.chrome.style(name));
        }
    }

    // ─── Tabs ────────────────────────────────────────────────────

    fn draw_tabs(&mut self, row: Rect, buf: &mut Buffer) {
        buf.set_style(row, self.chrome.style("panel"));
        let labels: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| format!("  {}  ", truncate_plain(&tab.title, TAB_WIDTH)))
            .collect();
        // Start late enough that the active tab always fits.
        let widths: Vec<usize> = labels.iter().map(|label| display_width(label)).collect();
        let mut first = 0;
        while first < self.active
            && widths[first..=self.active].iter().sum::<usize>() > usize::from(row.width)
        {
            first += 1;
        }
        let mut x = row.x;
        for (idx, label) in labels.iter().enumerate().skip(first) {
            if x >= row.right() {
                break;
            }
            let style = if idx == self.active {
                self.chrome.style("page").add_modifier(Modifier::BOLD)
            } else {
                self.chrome.style("panel.muted")
            };
            let (end, _) = buf.set_stringn(x, row.y, label, usize::from(row.right() - x), style);
            self.areas.tabs.push((Rect::new(x, row.y, end - x, 1), idx));
            x = end;
        }
    }

    // ─── Sidebar ─────────────────────────────────────────────────

    /// Whether there's room to read next to the sidebar.
    pub(super) fn side_fits(&self) -> bool {
        let side = self.areas.side.map_or(0, |side| side.width);
        self.areas.page.width + self.areas.bar.width + side >= MIN_WIDTH_FOR_SIDE
    }

    /// How wide the sidebar should be, or `None` to leave it out.
    fn side_width(&self, available: u16) -> Option<u16> {
        let side = self.side?;
        if available < MIN_WIDTH_FOR_SIDE && !self.side_focused {
            return None;
        }
        let widest = match side {
            Side::Contents => {
                let outline = self.tab().outline();
                if outline.is_empty() && !self.side_focused {
                    return None;
                }
                let top = outline.iter().map(|item| item.level).min().unwrap_or(1);
                outline
                    .iter()
                    .map(|item| display_width(&item.title) + usize::from(item.level - top) * 2)
                    .max()
            }
            Side::Files => self
                .files
                .entries
                .iter()
                .map(|entry| display_width(&entry.name) + 1)
                .max(),
        };
        let wanted = small(widest.unwrap_or(0) + 5);
        Some(
            wanted
                .clamp(SIDE_WIDTH.start, SIDE_WIDTH.end)
                .min(available / 2),
        )
    }

    fn draw_side(&mut self, area: Rect, buf: &mut Buffer) {
        buf.set_style(area, self.chrome.style("panel"));
        if area.height < 4 {
            return;
        }
        let mut x = area.x + 2;
        for (label, side) in [("contents", Side::Contents), ("files", Side::Files)] {
            let style = if self.side == Some(side) {
                self.chrome
                    .style("panel.accent")
                    .add_modifier(Modifier::BOLD)
            } else {
                self.chrome.style("panel.muted")
            };
            let left = usize::from(area.right().saturating_sub(x));
            let (end, _) = buf.set_stringn(x, area.y + 1, label, left, style);
            self.areas
                .side_heads
                .push((Rect::new(x, area.y + 1, end - x, 1), side));
            x = end + 2;
        }
        let rows = Rect::new(area.x, area.y + 3, area.width, area.height - 3);
        self.areas.side_rows = rows;
        match self.side {
            Some(Side::Files) => self.draw_files(rows, buf),
            _ => self.draw_contents(rows, buf),
        }
    }

    fn draw_contents(&mut self, area: Rect, buf: &mut Buffer) {
        let tab = &self.tabs[self.active];
        let current = tab.current_heading();
        let focus = self.side_focused.then_some(tab.outline_cursor);
        let outline = tab.outline();
        self.outline_offset = keep_visible(
            self.outline_offset,
            focus.or(current).filter(|_| !self.side_scrolled),
            usize::from(area.height),
            outline.len(),
        );
        let top = outline.iter().map(|item| item.level).min().unwrap_or(1);
        let rows = outline.iter().enumerate().skip(self.outline_offset);
        for ((idx, item), y) in rows.zip(area.top()..area.bottom()) {
            let depth = usize::from(item.level - top);
            let label = format!("{}{}", "  ".repeat(depth), item.title);
            let resting = if depth == 0 {
                "panel.strong"
            } else {
                "panel.text"
            };
            self.draw_side_row(
                Rect::new(area.x, y, area.width, 1),
                &label,
                RowState {
                    current: current == Some(idx),
                    cursor: focus == Some(idx),
                    resting,
                },
                buf,
            );
        }
    }

    fn draw_files(&mut self, area: Rect, buf: &mut Buffer) {
        let selected = (!self.side_scrolled).then_some(self.files.selected);
        self.files.offset = keep_visible(
            self.files.offset,
            selected,
            usize::from(area.height),
            self.files.entries.len(),
        );
        let open = self.tab().path.as_deref();
        let rows = self.files.entries.iter().enumerate();
        for ((idx, entry), y) in rows.skip(self.files.offset).zip(area.top()..area.bottom()) {
            let label = if entry.is_dir {
                format!("{}/", entry.name)
            } else {
                entry.name.clone()
            };
            self.draw_side_row(
                Rect::new(area.x, y, area.width, 1),
                &label,
                RowState {
                    current: Some(entry.path.as_path()) == open,
                    cursor: self.side_focused && idx == self.files.selected,
                    resting: if entry.is_dir {
                        "panel.accent"
                    } else {
                        "panel.text"
                    },
                },
                buf,
            );
        }
    }

    fn draw_side_row(&self, row: Rect, label: &str, state: RowState, buf: &mut Buffer) {
        let name = match state {
            RowState { cursor: true, .. } => "panel.cursor",
            RowState { current: true, .. } => "panel.active",
            RowState { resting, .. } => resting,
        };
        let style = self.chrome.style(name);
        buf.set_style(row, style);
        if state.current {
            let mark = self.chrome.style("panel.accent").bg(background(style));
            buf.set_string(row.x, row.y, self.glyphs.quote_bar(), mark);
        }
        let room = usize::from(row.width).saturating_sub(3);
        buf.set_string(row.x + 2, row.y, truncate_plain(label, room), style);
    }

    // ─── Status line ─────────────────────────────────────────────

    /// Returns where the text cursor goes, when typing a search.
    fn draw_status(&self, row: Rect, buf: &mut Buffer) -> Option<Cell> {
        let muted = self.chrome.style("panel.muted");
        buf.set_style(row, muted);

        let right = self.status_right();
        let width = small(display_width(&right));
        let mut end = row.right();
        // A message is only there for a moment, so it comes first.
        let message = self.toast.as_ref().map_or(0, |it| display_width(&it.text));
        let left = usize::from(row.width.saturating_sub(width + 6));
        let has_room = message <= left || self.unlock.is_some() || self.searching.is_some();
        if width + 4 < row.width && has_room {
            end = row.right() - width - 2;
            buf.set_string(end, row.y, right, muted);
        }

        let x = row.x + 2;
        let room = usize::from(end.saturating_sub(x + 2));
        if let Some(unlock) = &self.unlock {
            let label = if unlock.failed {
                ("error", "wrong password for ")
            } else {
                ("panel.accent", "password for ")
            };
            let name = truncate_plain(&unlock.name(), room / 2);
            let typed = "\u{2022}".repeat(unlock.typed.chars().count());
            return Some(self.draw_prompt(
                row,
                x,
                room,
                (label.0, &format!("{}{name}: ", label.1)),
                &typed,
                buf,
            ));
        }
        if self.searching.is_some() {
            let query = &self.tab().search.query;
            return Some(self.draw_prompt(row, x, room, ("panel.accent", "/"), query, buf));
        }
        if let Some(toast) = &self.toast {
            let name = if toast.error { "error" } else { "panel.strong" };
            let text = truncate_plain(&toast.text, room);
            buf.set_string(x, row.y, text, self.chrome.style(name));
            return None;
        }
        if let Some(link) = self
            .hover
            .as_ref()
            .and_then(|hover| self.tab().destination(hover.link))
        {
            let target = match link {
                Destination::Link(LinkTarget::Url(url)) => sanitize(&url).into_owned(),
                Destination::Link(LinkTarget::Anchor(anchor)) => format!("#{anchor}"),
                Destination::Page { page, .. } => format!("page {}", page + 1),
            };
            let accent = self.chrome.style("panel.accent");
            buf.set_string(x, row.y, truncate_plain(&target, room), accent);
            return None;
        }
        self.draw_breadcrumbs(x, row.y, room, buf);
        None
    }

    /// Something being typed, after a label with its style. Returns where the
    /// cursor belongs.
    fn draw_prompt(
        &self,
        row: Rect,
        x: u16,
        room: usize,
        (style, label): (&str, &str),
        typed: &str,
        buf: &mut Buffer,
    ) -> Cell {
        let (x, _) = buf.set_stringn(x, row.y, label, room, self.chrome.style(style));
        let room = room.saturating_sub(display_width(label));
        // What is long keeps its end in view, where the typing happens.
        let mut shown = typed;
        while display_width(shown) + 1 > room && !shown.is_empty() {
            shown = &shown[shown.chars().next().map_or(0, char::len_utf8)..];
        }
        let strong = self.chrome.style("panel.strong");
        let (at, _) = buf.set_stringn(x, row.y, shown, room, strong);
        Cell::new(at, row.y)
    }

    fn draw_breadcrumbs(&self, x: u16, y: u16, room: usize, buf: &mut Buffer) {
        let tab = self.tab();
        let mut crumbs = tab.breadcrumbs();
        if crumbs.is_empty() {
            crumbs.push(&tab.title);
        }
        let width = |crumbs: &[&str]| -> usize {
            crumbs
                .iter()
                .map(|crumb| display_width(crumb) + BETWEEN.len())
                .sum()
        };
        // The section being read matters most, so drop from the front.
        while crumbs.len() > 1 && width(&crumbs) > room {
            crumbs.remove(0);
        }
        let last = crumbs.len() - 1;
        let mut at = x;
        for (idx, crumb) in crumbs.iter().enumerate() {
            let left = room.saturating_sub(usize::from(at - x));
            let (name, text) = if idx == last {
                ("panel.text", truncate_plain(crumb, left))
            } else {
                ("panel.muted", format!("{crumb}{BETWEEN}"))
            };
            (at, _) = buf.set_stringn(at, y, text, left, self.chrome.style(name));
        }
    }

    fn status_right(&self) -> String {
        let tab = self.tab();
        let mut parts: Vec<String> = Vec::new();
        if !self.pending.is_empty() {
            parts.push("\u{2026}".to_string());
        }
        if !tab.search.query.is_empty() {
            let count = tab.search.matches.len();
            parts.push(match count {
                0 if tab.is_searching() => "searching".to_string(),
                0 => "no matches".to_string(),
                _ => format!("{} of {count}", tab.search.current + 1),
            });
        }
        if tab.fetch.is_some() {
            parts.push("fetching".to_string());
        } else if tab.origin.is_none() && self.is_streaming() {
            parts.push("streaming".to_string());
        }
        if tab.is_making() {
            parts.push("typesetting".to_string());
        }
        if tab.view == View::Source {
            parts.push(format!("line {}", tab.source_line()));
        }
        if let (Some(page), Some(sheets)) = (tab.current_page(), &tab.sheets) {
            parts.push(format!("page {} of {}", page + 1, sheets.page_count()));
        }
        let max = tab.max_scroll();
        if let Some(percent) = (tab.scroll * 100).checked_div(max) {
            let left = tab.words * (max - tab.scroll) / max;
            let minutes = left.div_ceil(WORDS_PER_MINUTE);
            if tab.view == View::Rendered && minutes > 1 {
                parts.push(match minutes {
                    ..100 => format!("{minutes} min left"),
                    _ => format!("{} h left", minutes / 60),
                });
            }
            parts.push(format!("{percent}%"));
        }
        parts.push("? keys".to_string());
        parts.join("  \u{b7}  ")
    }

    // ─── Overlays ────────────────────────────────────────────────

    fn draw_hints(&self, buf: &mut Buffer) {
        let Some(hints) = &self.hints else { return };
        let page = self.areas.page;
        let scroll = self.tab().scroll;
        for mark in &hints.marks {
            let Some(rest) = mark.label.strip_prefix(&hints.typed) else {
                continue;
            };
            let Some(y) = row_of(mark.at.line, scroll, page) else {
                continue;
            };
            // Sit just left of the target when there's room, so its text stays
            // readable.
            let width = mark.label.len();
            let x = page.x + small(mark.at.col.saturating_sub(width));
            if x + small(width) > page.right() {
                continue;
            }
            let typed = self.chrome.style("hint.typed");
            let (x, _) = buf.set_stringn(x, y, &hints.typed, width, typed);
            buf.set_string(x, y, rest, self.chrome.style("hint"));
        }
    }

    /// The footnote under the mouse, beside its reference.
    fn draw_note(&self, buf: &mut Buffer) {
        let Some(hover) = self.hover.as_ref().filter(|hover| !hover.note.is_empty()) else {
            return;
        };
        let page = self.areas.page;
        let Some(y) = row_of(hover.line, self.tab().scroll, page) else {
            return;
        };
        let widest = hover.note.iter().map(Line::width).max().unwrap_or(0);
        let width = (small(widest) + 4).min(page.width);
        let height = (small(hover.note.len()) + 2).min(page.height);
        let col = match (hover.link, &self.tab().sheets) {
            (LinkRef::Page { page, index }, Some(sheets)) => {
                let area = sheets.link(page, index);
                area.and_then(|link| sheets.cells(page, &link.rect))
                    .map_or(0, |cells| cells.start)
            }
            _ => self.tab().layout.lines.get(hover.line).map_or(0, |line| {
                let before = line
                    .runs
                    .iter()
                    .take_while(|run| run.link.map(LinkRef::Text) != Some(hover.link));
                before.map(super::super::lines::Run::width).sum::<usize>()
            }),
        };
        let x = (page.x + small(col)).min(page.right() - width);
        let below = y + 1 + height <= page.bottom();
        let top = if below {
            y + 1
        } else {
            y.saturating_sub(height)
        };
        let area = Rect::new(x, top.max(page.y), width, height);
        let inner = self.popup(area, "", buf);
        let base = self.chrome.style("popup");
        for (line, y) in hover.note.iter().zip(inner.top()..inner.bottom()) {
            draw_line(line, Cell::new(inner.x, y), inner.width, base, buf);
        }
    }

    fn draw_help(&mut self, area: Rect, buf: &mut Buffer) {
        let mut groups: Vec<Vec<(String, &str)>> = Vec::new();
        let mut last = "";
        for info in ACTIONS {
            if info.group != last {
                last = info.group;
                groups.push(vec![(String::new(), info.group)]);
            }
            let keys: Vec<String> = info.keys.iter().map(|keys| key_label(keys)).collect();
            if let Some(group) = groups.last_mut() {
                group.push((keys.join(" "), info.label));
            }
        }
        let columns = usize::from((area.width.saturating_sub(6) / COLUMN).clamp(1, 3));
        let total: usize = groups.iter().map(|group| group.len() + 1).sum();
        let tallest = total.div_ceil(columns) + 2;
        let mut flow: Vec<Vec<(String, &str)>> = vec![Vec::new()];
        for group in groups {
            let at = flow.len();
            let column = &mut flow[at - 1];
            if !column.is_empty() && column.len() + group.len() > tallest && at < columns {
                flow.push(group);
            } else {
                if !column.is_empty() {
                    column.push((String::new(), ""));
                }
                column.extend(group);
            }
        }
        let rows = flow.iter().map(Vec::len).max().unwrap_or(0);
        let width = (COLUMN * small(flow.len()) + 4).min(area.width);
        let height = (small(rows) + 4).min(area.height);
        let popup = centered(area, width, height);
        let hidden = (rows + 4).saturating_sub(usize::from(height));
        let title = if hidden > 0 {
            "keys, more with j"
        } else {
            "keys"
        };
        let inner = self.popup(popup, title, buf);
        let top = self.help.unwrap_or(0).min(hidden);
        self.help = Some(top);
        for (column, x) in flow.iter().zip((inner.x..).step_by(usize::from(COLUMN))) {
            let shown = column.iter().skip(top);
            for ((keys, label), y) in shown.zip(inner.top()..inner.bottom()) {
                let room = |x: u16| usize::from(inner.right().saturating_sub(x));
                if keys.is_empty() {
                    let style = self.chrome.style("popup.title");
                    buf.set_stringn(x, y, label, room(x), style);
                } else {
                    buf.set_stringn(x, y, keys, room(x), self.chrome.style("popup.key"));
                    let x = x + KEYS;
                    buf.set_stringn(x, y, label, room(x), self.chrome.style("popup.text"));
                }
            }
        }
    }

    /// Returns where the text cursor goes.
    fn draw_finder(&self, finder: &mut Finder, area: Rect, buf: &mut Buffer) -> Cell {
        let popup = if finder.kind == Kind::Themes {
            // Off to the side, so the document shows what the theme does.
            let width = 44.min(area.width);
            let height = area.height.saturating_sub(4).max(6).min(area.height);
            Rect::new(
                area.right().saturating_sub(width + 3).max(area.x),
                area.y + (area.height - height) / 2,
                width,
                height,
            )
        } else {
            let width = area.width.saturating_sub(8).clamp(4, 96).min(area.width);
            let height = (area.height * 3 / 5).max(8).min(area.height);
            let mut popup = centered(area, width, height);
            popup.y = area.y + (area.height - height) / 4;
            popup
        };
        let inner = self.popup(popup, finder.kind.title(), buf);
        if inner.height < 3 || inner.width < 8 {
            return Cell::new(inner.x, inner.y);
        }

        let prompt = Cell::new(inner.x, inner.y);
        buf.set_string(
            prompt.x,
            prompt.y,
            "\u{276f}",
            self.chrome.style("popup.key"),
        );
        let count = if finder.query.is_empty() {
            finder.rows.len().to_string()
        } else {
            format!("{}/{}", finder.rows.len(), finder.items.len())
        };
        let count_x = inner.right().saturating_sub(small(count.len()));
        buf.set_string(count_x, inner.y, &count, self.chrome.style("popup.muted"));
        let room = usize::from(count_x.saturating_sub(inner.x + 3));
        let (cursor, _) = buf.set_stringn(
            inner.x + 2,
            inner.y,
            &finder.query,
            room,
            self.chrome.style("popup.text"),
        );

        let rows = Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 2);
        finder.area = rows;
        finder.offset = keep_visible(
            finder.offset,
            Some(finder.selected),
            usize::from(rows.height),
            finder.rows.len(),
        );
        if finder.rows.is_empty() {
            let hint = match finder.kind {
                Kind::Grep if finder.query.trim().chars().count() < 2 => "type to search",
                Kind::Files if finder.items.is_empty() => "no documents here",
                Kind::Headings if finder.items.is_empty() => "no headings in this document",
                Kind::Bookmarks if finder.items.is_empty() => "no bookmarks yet",
                _ => "nothing matches",
            };
            buf.set_string(rows.x + 2, rows.y, hint, self.chrome.style("popup.muted"));
        }
        let visible = finder.rows.iter().enumerate().skip(finder.offset);
        for ((idx, row), y) in visible.zip(rows.top()..rows.bottom()) {
            self.draw_finder_row(
                &finder.items[row.item],
                row,
                idx == finder.selected,
                Rect::new(rows.x, y, rows.width, 1),
                buf,
            );
        }
        Cell::new(cursor, inner.y)
    }

    fn draw_finder_row(&self, item: &Item, row: &Row, on: bool, area: Rect, buf: &mut Buffer) {
        let base = self
            .chrome
            .style(if on { "popup.cursor" } else { "popup.text" });
        let over = |name: &str| self.chrome.style(name).bg(background(base));
        buf.set_style(area, base);
        if on {
            buf.set_string(area.x, area.y, self.glyphs.quote_bar(), over("popup.key"));
        }
        let mut end = area.right().saturating_sub(1);
        if !item.swatch.is_empty() {
            let width = small(item.swatch.len() * 2 - 1);
            end = end.saturating_sub(width);
            let page = to_color(item.swatch[0]);
            for (color, x) in item.swatch[1..].iter().zip((end..).step_by(2)) {
                let dot = Style::new().fg(to_color(*color)).bg(page);
                buf.set_string(x, area.y, "\u{25cf} ", dot);
            }
            end = end.saturating_sub(1);
            buf.set_string(end, area.y, " ", Style::new().bg(page));
            end = end.saturating_sub(1);
        }
        let x = area.x + 2 + small(item.indent);
        if !item.detail.is_empty() {
            // The label comes first; details get what's left, up to half.
            let room = usize::from(end.saturating_sub(x));
            let spare = room.saturating_sub(display_width(&item.label) + 2);
            let detail = truncate_plain(&item.detail, spare.max(room / 2));
            end = end.saturating_sub(small(display_width(&detail)));
            buf.set_string(end, area.y, detail, over("popup.muted"));
            end = end.saturating_sub(2);
        }
        let label = truncate_plain(&item.label, usize::from(end.saturating_sub(x)));
        let found = over("popup.match").add_modifier(Modifier::BOLD);
        let mut at = x;
        for (idx, ch) in label.chars().enumerate() {
            let hit = u32::try_from(idx).is_ok_and(|idx| row.matched.binary_search(&idx).is_ok());
            let style = if hit { found } else { base };
            (at, _) = buf.set_stringn(at, area.y, ch.to_string(), 2, style);
        }
    }

    /// Clear `area` for a popup, title on its first row. Returns the space
    /// inside.
    fn popup(&self, area: Rect, title: &str, buf: &mut Buffer) -> Rect {
        Clear.render(area, buf);
        buf.set_style(area, self.chrome.style("popup"));
        let mut inner = Rect::new(
            area.x + 2,
            area.y + 1,
            area.width.saturating_sub(4),
            area.height.saturating_sub(2),
        );
        if !title.is_empty() && inner.height > 2 {
            let style = self.chrome.style("popup.title");
            buf.set_stringn(inner.x, inner.y, title, usize::from(inner.width), style);
            inner.y += 2;
            inner.height -= 2;
        }
        inner
    }
}

/// Make do with the colors there are. Without any, only how light things are
/// remains, so that marks still show. The pictures of kitty's protocol are left
/// alone: what looks like the color of their cells is a number.
fn limit_colors(buf: &mut Buffer, tier: ColorTier) {
    let limit = |color: Color| match (color, tier) {
        (Color::Rgb(r, g, b), ColorTier::None) => {
            let light = (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000;
            let light = u8::try_from(light).unwrap_or(u8::MAX);
            Color::Rgb(light, light, light)
        }
        (Color::Rgb(r, g, b), ColorTier::Ansi256) => Color::Indexed(rgb_to_256(Rgb(r, g, b))),
        (Color::Rgb(r, g, b), ColorTier::Ansi16) => Color::Indexed(rgb_to_16(Rgb(r, g, b))),
        (other, _) => other,
    };
    if tier == ColorTier::TrueColor {
        return;
    }
    for cell in &mut buf.content {
        if Placeholders::is_part_of_picture(cell) {
            continue;
        }
        let was_visible = cell.fg != cell.bg;
        cell.fg = limit(cell.fg);
        cell.bg = limit(cell.bg);
        if was_visible && cell.fg == cell.bg {
            let is_dark = matches!(cell.bg, Color::Indexed(0..=6 | 8));
            cell.fg = Color::Indexed(if is_dark { 7 } else { 0 });
        }
    }
}

#[derive(Clone, Copy)]
struct RowState {
    current: bool,
    cursor: bool,
    /// Style name when neither applies.
    resting: &'static str,
}

fn draw_line(line: &Line, at: Cell, width: u16, base: Style, buf: &mut Buffer) {
    let right = at.x + width;
    let mut x = at.x;
    for run in &line.runs {
        if x >= right {
            break;
        }
        let room = usize::from(right - x);
        (x, _) = buf.set_stringn(x, at.y, &run.text, room, base.patch(to_style(&run.style)));
    }
}

/// Restyle a stretch of already drawn document cells.
fn paint(stretch: Stretch, page: Rect, scroll: usize, style: Style, buf: &mut Buffer) {
    let Some(y) = row_of(stretch.line, scroll, page) else {
        return;
    };
    let clamp = |col: usize| (page.x.saturating_add(small(col))).min(page.right());
    let (start, end) = (clamp(stretch.start), clamp(stretch.end));
    buf.set_style(Rect::new(start, y, end - start, 1), style);
}

/// The screen row showing document line `line`.
fn row_of(line: usize, scroll: usize, page: Rect) -> Option<u16> {
    let row = u16::try_from(line.checked_sub(scroll)?).ok()?;
    (row < page.height).then(|| page.y + row)
}

/// Scroll a list just enough to show `selected`, with some context around it.
fn keep_visible(offset: usize, selected: Option<usize>, height: usize, len: usize) -> usize {
    let mut offset = offset;
    if let Some(selected) = selected {
        let margin = (height / 6).min(3);
        offset = offset
            .min(selected.saturating_sub(margin))
            .max((selected + margin + 1).saturating_sub(height));
    }
    offset.min(len.saturating_sub(height))
}

/// Keep ratatui from printing the second cell of emoji with a variation
/// selector, such as a red heart. It does so as an explicit clear, without
/// moving the cursor, which the terminal has already advanced past both cells.
/// The blank then lands on the next cell over and stays there.
fn skip_emoji_tails(buf: &mut Buffer) {
    let width = usize::from(buf.area.width);
    for idx in 0..buf.content.len() {
        let symbol = buf.content[idx].symbol();
        if symbol.contains('\u{fe0f}') && display_width(symbol) > 1 && (idx + 1) % width != 0 {
            buf.content[idx + 1].set_diff_option(CellDiffOption::Skip);
        }
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// The marks that touch these rows of a page, and something to tell them from
/// others by.
fn marks_within(marks: &[Highlight], rows: &Range<usize>, row: u32) -> (Arc<[Highlight]>, u64) {
    let row = f32::from(u16::try_from(row).unwrap_or(u16::MAX));
    let edge = |rows: usize| f32::from(small(rows)) * row;
    let (top, bottom) = (edge(rows.start), edge(rows.end));
    let marks: Arc<[Highlight]> = marks
        .iter()
        .filter(|mark| mark.rect.y0 < bottom && mark.rect.y1 > top)
        .copied()
        .collect();
    let mut hasher = DefaultHasher::new();
    for Highlight { rect, color } in &*marks {
        [rect.x0, rect.y0, rect.x1, rect.y1]
            .map(f32::to_bits)
            .hash(&mut hasher);
        color.0.hash(&mut hasher);
    }
    (marks, hasher.finish())
}

fn to_image(Rgb(r, g, b): Rgb) -> image::Rgb<u8> {
    image::Rgb([r, g, b])
}

fn small(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

fn background(style: Style) -> Color {
    style.bg.unwrap_or(Color::Reset)
}

fn to_color(Rgb(r, g, b): Rgb) -> Color {
    Color::Rgb(r, g, b)
}

fn to_style(style: &crate::render::terminal::style::Style) -> Style {
    let mut out = Style::new();
    out.fg = style.fg.map(to_color);
    out.bg = style.bg.map(to_color);
    for (on, modifier) in [
        (style.bold, Modifier::BOLD),
        (style.italic, Modifier::ITALIC),
        (style.underline, Modifier::UNDERLINED),
        (style.strikethrough, Modifier::CROSSED_OUT),
        (style.dim, Modifier::DIM),
    ] {
        if on {
            out = out.add_modifier(modifier);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_scroll_only_as_far_as_needed() {
        assert_eq!(keep_visible(0, Some(2), 10, 50), 0);
        assert_eq!(keep_visible(0, Some(12), 10, 50), 4);
        assert_eq!(keep_visible(20, Some(12), 10, 50), 11);
        assert_eq!(keep_visible(0, Some(49), 10, 50), 40);
        assert_eq!(keep_visible(7, None, 10, 12), 2);
        assert_eq!(keep_visible(3, Some(0), 10, 4), 0);
    }
}
