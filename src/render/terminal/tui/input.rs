//! Keys and mouse: what each one does given what's on screen.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position as Cell, Rect};

use crate::render::terminal::caps::ColorTier;
use crate::render::terminal::compose::{Column, ComposeOptions, compose};
use crate::render::terminal::lines::{NoFigures, Tag};
use crate::render::terminal::model::{Block, LinkTarget, RenderedDoc, Span};

use super::actions::{Action, Chord, Lookup};
use super::finder::{Choice, Finder, Kind};
use super::select::{Point, Selection, paragraph_at, word_at};
use super::tab::{Destination, Jump, LinkRef, View};
use super::text::truncate_plain;
use super::{App, Drag, Hints, Hover, MEASURES, Mark, Side, Skin, Target};

const WHEEL: isize = 3;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Letters for hints, easiest to reach first.
const HINT_KEYS: &[u8] = b"asdfjklghqwertyuiopzxcvbnm";
const NOTE_WIDTH: usize = 56;
const MIN_MEASURE: usize = 40;

impl App {
    // ─── Keys ────────────────────────────────────────────────────

    pub(super) fn on_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let interrupt = code == KeyCode::Char('c') && mods.contains(KeyModifiers::CONTROL);
        if self.finder.is_some() {
            self.finder_key(if interrupt { KeyCode::Esc } else { code }, mods);
        } else if self.unlock.is_some() {
            self.unlock_key(if interrupt { KeyCode::Esc } else { code }, mods);
        } else if self.searching.is_some() {
            self.search_key(if interrupt { KeyCode::Esc } else { code }, mods);
        } else if self.hints.is_some() {
            self.hint_key(code);
        } else if let Some(row) = self.help {
            self.help = match code {
                KeyCode::Char('j' | 'd' | ' ') | KeyCode::Down | KeyCode::PageDown => Some(row + 5),
                KeyCode::Char('k' | 'u') | KeyCode::Up | KeyCode::PageUp => {
                    Some(row.saturating_sub(5))
                }
                _ => None,
            };
        } else {
            self.normal_key(code, mods);
        }
    }

    pub(super) fn on_paste(&mut self, text: &str) {
        let text = text.lines().next().unwrap_or_default();
        if let Some(finder) = &mut self.finder {
            finder.set_query(format!("{}{text}", finder.query));
            self.preview_theme();
        } else if let Some(unlock) = &mut self.unlock {
            unlock.typed.push_str(text);
        } else if let Some(from) = self.searching {
            self.tab_mut().search.query.push_str(text);
            self.tab_mut().search_from(from);
        }
    }

    fn normal_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if code == KeyCode::Esc {
            self.dismiss();
            return;
        }
        if self.side_focused && self.side_key(code) {
            self.pending.clear();
            return;
        }
        self.pending.push(Chord::new(code, mods));
        match self.keymap.lookup(&self.pending) {
            Lookup::Pending => {}
            Lookup::Run(action) => {
                self.pending.clear();
                self.run(action);
            }
            // The second key may start something of its own.
            Lookup::Unbound if self.pending.len() > 1 => {
                self.pending.clear();
                self.normal_key(code, mods);
            }
            Lookup::Unbound => self.pending.clear(),
        }
    }

    /// Escape backs out of one thing at a time and never quits.
    fn dismiss(&mut self) {
        if !self.pending.is_empty() {
            self.pending.clear();
        } else if self.unselect() || self.toast.take().is_some() {
        } else if self.side_focused {
            self.side_focused = false;
        } else {
            self.tab_mut().clear_search();
            self.tab_mut().changed.clear();
        }
    }

    /// Returns whether anything was selected.
    pub(super) fn unselect(&mut self) -> bool {
        let sheets = self.tab_mut().sheets.as_mut();
        let marked = sheets.and_then(|sheets| sheets.marked.take()).is_some();
        self.selection.take().is_some() || marked
    }

    pub(super) fn run(&mut self, action: Action) {
        let height = isize::try_from(self.tab().height).unwrap_or(isize::MAX);
        let page = (height - 2).max(1);
        match action {
            Action::Down => self.scroll_by(1),
            Action::Up => self.scroll_by(-1),
            Action::HalfDown => self.glide_by(height / 2),
            Action::HalfUp => self.glide_by(-height / 2),
            Action::PageDown => self.glide_by(page),
            Action::PageUp => self.glide_by(-page),
            Action::Top => self.glide_to(0),
            Action::Bottom => self.glide_to(usize::MAX),
            Action::HeadingNext | Action::HeadingPrev if self.tab().outline().is_empty() => {
                self.step_page(action == Action::HeadingNext, page);
            }
            Action::HeadingNext => self.move_with(|tab| tab.step_heading(true)),
            Action::HeadingPrev => self.move_with(|tab| tab.step_heading(false)),
            Action::NextPage => self.step_page(true, page),
            Action::PrevPage => self.step_page(false, page),

            Action::Search => {
                self.searching = Some(self.tab().scroll);
                self.tab_mut().clear_search();
            }
            Action::NextMatch => self.move_with(|tab| tab.step_match(true)),
            Action::PrevMatch => self.move_with(|tab| tab.step_match(false)),
            Action::FindHeading => self.find_heading(),
            Action::FindFile => self.finder = Some(Finder::files(&self.root())),
            Action::GlobalSearch => self.finder = Some(Finder::grep(&self.root())),
            Action::Commands => self.finder = Some(Finder::commands()),
            Action::Bookmarks if self.bookmarks.is_empty() => {
                self.say("no bookmarks yet, add them under [bookmarks] in config.toml");
            }
            Action::Bookmarks => self.finder = Some(Finder::bookmarks(&self.bookmarks)),

            Action::Follow => self.show_hints(Target::is_link, "no links on screen"),
            Action::CopyCode => self.copy_code(),
            Action::Back => self.travel(true),
            Action::Forward => self.travel(false),

            Action::ToggleOutline => self.toggle_side(Side::Contents),
            Action::ToggleBrowser => self.toggle_side(Side::Files),
            Action::ToggleFocus => self.toggle_focus(),
            Action::Theme => self.find_theme(),
            Action::Measure => self.step_measure(),
            Action::Wider => self.change_measure(true),
            Action::Narrower => self.change_measure(false),
            Action::TogglePages => self.toggle_pages(),
            Action::OriginalColors => self.toggle_original_colors(),
            Action::ToggleFold => {
                if self.tab().view == View::Rendered && self.tab_mut().toggle_fold().is_none() {
                    self.say("nothing to fold here");
                }
            }
            Action::FoldAll => {
                if self.tab().view == View::Rendered {
                    self.tab_mut().toggle_all_folds();
                }
            }
            Action::ToggleSource => {
                let source = self.tab().view == View::Source;
                self.show_as(if source { View::Rendered } else { View::Source });
            }

            Action::Edit => self.edit(),
            Action::TabNext => self.step_tab(true),
            Action::TabPrev => self.step_tab(false),
            Action::TabClose => self.close_tab(),
            Action::Help => self.help = Some(0),
            Action::Quit => self.quit = true,
        }
    }

    fn step_measure(&mut self) {
        let next = MEASURES
            .iter()
            .find(|cols| **cols > self.measure)
            .unwrap_or(&MEASURES[0]);
        self.set_measure(*next);
    }

    fn set_measure(&mut self, measure: usize) {
        self.measure = measure;
        self.say(match measure {
            usize::MAX => "full width".to_string(),
            cols => format!("{cols} columns wide"),
        });
    }

    /// Change the width a little, from what it comes to in this window.
    fn change_measure(&mut self, wider: bool) {
        const STEP: usize = 10;
        let room = usize::from(self.areas.page.width);
        let now = self.measure.min(room);
        if wider && now == room {
            self.set_measure(usize::MAX);
        } else if wider {
            self.set_measure((now / STEP + 1) * STEP);
        } else {
            self.set_measure((now.div_ceil(STEP) - 1).max(MIN_MEASURE / STEP) * STEP);
        }
    }

    /// Next or previous page. Text has none, so there it's a screenful.
    fn step_page(&mut self, forward: bool, screenful: isize) {
        if self.tab().view == View::Pages {
            self.move_with(|tab| tab.step_page(forward));
        } else {
            self.glide_by(if forward { screenful } else { -screenful });
        }
    }

    fn show_as(&mut self, view: View) {
        self.unselect();
        self.glide = None;
        let context = self.figure_context();
        self.tab_mut().show_as(view, &context);
    }

    fn toggle_pages(&mut self) {
        if self.tab().view == View::Pages {
            self.show_as(View::Rendered);
        } else if !self.figures.shows_pages() {
            self.say("pages need a terminal that shows pictures");
        } else {
            self.show_as(View::Pages);
        }
    }

    fn toggle_original_colors(&mut self) {
        if !self.tab().came_as_pages() {
            self.say("only PDFs have colors of their own");
            return;
        }
        self.original_colors = !self.original_colors;
        self.tab_mut().invalidate();
        self.say(if self.original_colors {
            "original colors"
        } else {
            "theme colors"
        });
    }

    fn copy(&mut self, text: &str, what: &str) {
        match (self.clipboard)(text) {
            Ok(()) => self.say(format!("copied {what}")),
            Err(_) => self.complain("the terminal refused the clipboard"),
        }
    }

    // ─── Sidebar ─────────────────────────────────────────────────

    fn toggle_side(&mut self, side: Side) {
        if self.side == Some(side) && self.areas.side.is_some() {
            if side == Side::Contents {
                self.contents = false;
            }
            self.side = self.contents.then_some(Side::Contents);
            self.side_focused = false;
            return;
        }
        self.side = Some(side);
        self.contents |= side == Side::Contents;
        if side == Side::Files {
            self.browse(self.root());
        }
        // In a narrow terminal the sidebar only shows while it has focus.
        if side == Side::Files || !self.side_fits() {
            self.side_focused = false;
            self.toggle_focus();
        }
    }

    fn toggle_focus(&mut self) {
        self.side_focused = !self.side_focused && self.side.is_some();
        if self.side_focused && self.side == Some(Side::Contents) {
            let current = self.tab().current_heading().unwrap_or(0);
            self.tab_mut().outline_cursor = current;
        }
    }

    /// Keys while the sidebar has focus. `false` passes the key on.
    fn side_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Down | KeyCode::Char('j') => self.side_step(1),
            KeyCode::Up | KeyCode::Char('k') => self.side_step(-1),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.side_open(),
            KeyCode::Left | KeyCode::Char('h') if self.side == Some(Side::Files) => {
                if let Some(parent) = self.files.root.parent() {
                    self.browse(parent.to_path_buf());
                }
            }
            _ => return false,
        }
        true
    }

    fn side_step(&mut self, by: isize) {
        self.side_scrolled = false;
        let step = |at: usize, len: usize| at.saturating_add_signed(by).min(len.saturating_sub(1));
        match self.side {
            Some(Side::Files) => {
                self.files.selected = step(self.files.selected, self.files.entries.len());
            }
            Some(Side::Contents) => {
                let tab = self.tab_mut();
                tab.outline_cursor = step(tab.outline_cursor, tab.outline().len());
            }
            None => {}
        }
    }

    fn side_open(&mut self) {
        match self.side {
            Some(Side::Files) => {
                if let Some(entry) = self.files.entries.get(self.files.selected).cloned() {
                    self.open_path(&entry.path);
                }
            }
            Some(Side::Contents) => {
                let cursor = self.tab().outline_cursor;
                if cursor < self.tab().outline().len() {
                    self.move_with(|tab| tab.go_to_entry(cursor));
                    self.side_focused = false;
                }
            }
            None => {}
        }
    }

    // ─── Search ──────────────────────────────────────────────────

    fn search_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let Some(from) = self.searching else { return };
        let tab = self.tab_mut();
        match code {
            KeyCode::Esc => {
                tab.clear_search();
                tab.scroll_to(from);
                self.searching = None;
            }
            KeyCode::Enter => {
                let missed = tab.search.matches.is_empty()
                    && !tab.search.query.is_empty()
                    && !tab.is_searching();
                self.searching = None;
                if missed {
                    let query = truncate_plain(&self.tab().search.query, 40);
                    self.say(format!("no matches for {query}"));
                }
            }
            KeyCode::Down => tab.step_match(true),
            KeyCode::Up => tab.step_match(false),
            _ => {
                if edit_text(&mut tab.search.query, code, mods) {
                    tab.search_from(from);
                }
            }
        }
    }

    // ─── Finder ──────────────────────────────────────────────────

    fn find_heading(&mut self) {
        let tab = self.tab();
        let current = tab.current_heading();
        if let (Some(sheets), View::Pages) = (&tab.sheets, tab.view) {
            let finder = Finder::pages(tab.outline(), sheets.page_count(), current);
            self.finder = Some(finder);
        } else if tab.outline().is_empty() {
            self.say("no headings here");
        } else {
            self.finder = Some(Finder::headings(tab.outline(), current));
        }
    }

    fn find_theme(&mut self) {
        let themes: Vec<_> = crate::theme::builtin::list_themes()
            .iter()
            .map(|info| (info.name.to_string(), Skin::builtin(info.name).palette))
            .collect();
        self.previous_skin = Some(self.skin.clone());
        self.finder = Some(Finder::themes(&themes, self.skin.name.as_deref()));
    }

    fn finder_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let Some(finder) = &mut self.finder else {
            return;
        };
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        match code {
            KeyCode::Esc => {
                self.finder = None;
                self.dismiss_preview();
                return;
            }
            KeyCode::Enter => {
                self.choose();
                return;
            }
            KeyCode::Down | KeyCode::Tab => finder.step(1),
            KeyCode::Up | KeyCode::BackTab => finder.step(-1),
            KeyCode::Char('n' | 'j') if ctrl => finder.step(1),
            KeyCode::Char('p' | 'k') if ctrl => finder.step(-1),
            KeyCode::PageDown => finder.step(10),
            KeyCode::PageUp => finder.step(-10),
            _ => {
                let mut query = finder.query.clone();
                if edit_text(&mut query, code, mods) {
                    finder.set_query(query);
                }
            }
        }
        self.preview_theme();
    }

    /// Go back to the theme from before the finder tried others on.
    pub(super) fn dismiss_preview(&mut self) {
        if let Some(skin) = self.previous_skin.take() {
            self.set_skin(skin);
        }
    }

    /// Show the selected theme on the document right away.
    fn preview_theme(&mut self) {
        let Some(Choice::Theme(name)) = self.finder.as_ref().and_then(Finder::choice) else {
            return;
        };
        if self.skin.name.as_deref() != Some(name) {
            let skin = Skin::builtin(name);
            self.set_skin(skin);
        }
    }

    fn choose(&mut self) {
        let Some(finder) = self.finder.take() else {
            return;
        };
        let query = finder.query.trim().to_string();
        let kind = finder.kind;
        match finder.choice().cloned() {
            // Enter on an empty list isn't a decision; keep typing.
            None => self.finder = Some(finder),
            Some(Choice::Open(path)) if kind == Kind::Bookmarks => self.open_bookmark(&path),
            Some(Choice::Open(path)) => self.open_path(&path),
            Some(Choice::OpenAt { path, line }) => {
                if self.open_file(&path, Some(Jump::SourceLine(line))) {
                    self.tab_mut().search.query = query;
                }
            }
            Some(Choice::Heading(entry)) => self.move_with(|tab| tab.go_to_entry(entry)),
            Some(Choice::Page(page)) => self.move_with(|tab| tab.go_to_page(page, None)),
            Some(Choice::Run(action)) => self.run(action),
            Some(Choice::Theme(name)) => {
                self.previous_skin = None;
                self.saved_theme = Some(name);
            }
        }
    }

    // ─── Hints ───────────────────────────────────────────────────

    /// Label everything on screen that `wanted` accepts.
    fn show_hints(&mut self, wanted: fn(Target) -> bool, none: &str) {
        let mut targets = self.targets_on_screen();
        targets.retain(|(target, _)| wanted(*target));
        if targets.is_empty() {
            self.say(none);
            return;
        }
        let labels = hint_labels(targets.len());
        self.hints = Some(Hints {
            marks: labels
                .into_iter()
                .zip(targets)
                .map(|(label, (target, at))| Mark { label, at, target })
                .collect(),
            typed: String::new(),
        });
    }

    fn targets_on_screen(&self) -> Vec<(Target, Point)> {
        let tab = self.tab();
        if let (Some(sheets), View::Pages) = (&tab.sheets, tab.view) {
            let screen = tab.scroll..tab.scroll + tab.height;
            let links = sheets.links_in(&screen).into_iter();
            return links
                .map(|((page, index), at)| (Target::Link(LinkRef::Page { page, index }), at))
                .collect();
        }
        let mut out: Vec<(Target, Point)> = Vec::new();
        let visible = tab.layout.lines.iter().enumerate();
        for (idx, line) in visible.skip(tab.scroll).take(tab.height) {
            if let Tag::Code { id } = line.tag
                && !out.iter().any(|(target, _)| *target == Target::Code(id))
            {
                let col = line.runs.first().map_or(0, super::super::lines::Run::width);
                out.push((Target::Code(id), Point { line: idx, col }));
            }
            let mut col = 0;
            let mut previous = None;
            for run in &line.runs {
                // A link split into several runs, wrapped, or on a picture
                // gets one hint.
                if let Some(link) = run.link.filter(|link| previous != Some(*link)) {
                    let target = Target::Link(LinkRef::Text(link));
                    let goes_on = match line.tag {
                        Tag::Figure { row, .. } => row > 0,
                        _ => line.glue.is_some(),
                    };
                    let wrapped = goes_on && out.last().is_some_and(|(t, _)| *t == target);
                    if !wrapped {
                        out.push((target, Point { line: idx, col }));
                    }
                }
                previous = run.link;
                col += run.width();
            }
        }
        out
    }

    fn hint_key(&mut self, code: KeyCode) {
        let Some(mut hints) = self.hints.take() else {
            return;
        };
        match code {
            KeyCode::Char(ch) => hints.typed.push(ch.to_ascii_lowercase()),
            KeyCode::Backspace => {
                hints.typed.pop();
            }
            _ => return,
        }
        if let Some(mark) = hints.marks.iter().find(|mark| mark.label == hints.typed) {
            self.act_on(mark.target);
        } else if hints
            .marks
            .iter()
            .any(|mark| mark.label.starts_with(&hints.typed))
        {
            self.hints = Some(hints);
        }
    }

    fn act_on(&mut self, target: Target) {
        match target {
            Target::Link(link) => match self.tab().destination(link) {
                Some(Destination::Link(target)) => self.follow(&target),
                Some(Destination::Page { page, y, .. }) => {
                    self.leap(|tab| {
                        tab.go_to_page(page, y);
                        true
                    });
                }
                None => {}
            },
            Target::Code(id) => {
                if let Some(code) = self.tab().layout.codes.get(id).cloned() {
                    let what = match code.lines().count() {
                        1 => "1 line of code".to_string(),
                        lines => format!("{lines} lines of code"),
                    };
                    self.copy(&code, &what);
                }
            }
        }
    }

    fn copy_code(&mut self) {
        let blocks: Vec<Target> = self
            .targets_on_screen()
            .into_iter()
            .map(|(target, _)| target)
            .filter(|target| !target.is_link())
            .collect();
        match blocks.as_slice() {
            [only] => self.act_on(*only),
            _ => self.show_hints(|target| !target.is_link(), "no code on screen"),
        }
    }

    // ─── Editor ──────────────────────────────────────────────────

    fn edit(&mut self) {
        let Some(path) = self.tab().path.clone() else {
            self.say("this document isn't a local file");
            return;
        };
        let command = ["VISUAL", "EDITOR"]
            .into_iter()
            .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()));
        let Some(command) = command else {
            self.say("set $EDITOR to edit from here");
            return;
        };
        if self.tab().came_as_pages() {
            self.say("PDFs can't be edited here");
            return;
        }
        let line = self.tab().source_line();
        let result = super::editor::run(&command, &path, line);
        // The editor had the screen, and leaving it dropped our images.
        self.repaint = true;
        self.figures.forget_encoded();
        match result {
            Ok(()) => self.reload(self.active),
            Err(error) => self.complain(format!("{command}: {error}")),
        }
    }

    // ─── Mouse ───────────────────────────────────────────────────

    /// Returns whether anything visible changed.
    pub(super) fn on_mouse(&mut self, mouse: MouseEvent) -> bool {
        let at = Cell::new(mouse.column, mouse.row);
        if self.finder.is_some() {
            return self.finder_mouse(mouse.kind, at);
        }
        let press = matches!(mouse.kind, MouseEventKind::Down(_));
        if let Some(row) = self.help {
            self.help = match mouse.kind {
                MouseEventKind::ScrollDown => Some(row + 3),
                MouseEventKind::ScrollUp => Some(row.saturating_sub(3)),
                _ if press => None,
                _ => return false,
            };
            return true;
        }
        if press && self.hints.is_some() {
            self.hints = None;
            return true;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => self.wheel(at, WHEEL),
            MouseEventKind::ScrollUp => self.wheel(at, -WHEEL),
            MouseEventKind::Down(MouseButton::Left) => self.press(at),
            MouseEventKind::Drag(MouseButton::Left) => self.dragged(at),
            MouseEventKind::Up(MouseButton::Left) => self.released(),
            MouseEventKind::Moved => return self.hovered(at),
            _ => return false,
        }
        true
    }

    fn finder_mouse(&mut self, kind: MouseEventKind, at: Cell) -> bool {
        let Some(finder) = &mut self.finder else {
            return false;
        };
        let inside = finder.area.contains(at);
        let row = finder.offset + usize::from(at.y.saturating_sub(finder.area.y));
        match kind {
            MouseEventKind::ScrollDown => finder.step(3),
            MouseEventKind::ScrollUp => finder.step(-3),
            MouseEventKind::Down(MouseButton::Left) if inside => {
                if finder.select_row(row) {
                    self.preview_theme();
                    self.choose();
                }
                return true;
            }
            _ => return false,
        }
        self.preview_theme();
        true
    }

    fn wheel(&mut self, at: Cell, by: isize) {
        if self.areas.side.is_some_and(|side| side.contains(at)) {
            let offset = match self.side {
                Some(Side::Files) => &mut self.files.offset,
                _ => &mut self.outline_offset,
            };
            *offset = offset.saturating_add_signed(by);
            self.side_scrolled = true;
        } else {
            self.scroll_by(by);
            self.hover = None;
        }
    }

    fn press(&mut self, at: Cell) {
        self.toast = None;
        self.hover = None;
        if let Some((_, idx)) = self.areas.tabs.iter().find(|(area, _)| area.contains(at)) {
            self.switch_tab(*idx);
            return;
        }
        if let Some((_, side)) = self
            .areas
            .side_heads
            .iter()
            .find(|(area, _)| area.contains(at))
        {
            if self.side != Some(*side) {
                self.toggle_side(*side);
            }
            return;
        }
        if self.areas.side_rows.contains(at) {
            self.press_side(usize::from(at.y - self.areas.side_rows.y));
            return;
        }
        if self.areas.bar.contains(at) {
            self.drag = Some(Drag::Scrollbar);
            self.scroll_to_bar(at);
            return;
        }
        if self.areas.page.contains(at) {
            self.side_focused = false;
            self.press_page(self.point_at(at));
        }
    }

    fn press_side(&mut self, row: usize) {
        match self.side {
            Some(Side::Files) => {
                let idx = self.files.offset + row;
                if idx < self.files.entries.len() {
                    self.files.selected = idx;
                    self.side_open();
                }
            }
            Some(Side::Contents) => {
                let idx = self.outline_offset + row;
                if idx < self.tab().outline().len() {
                    self.tab_mut().outline_cursor = idx;
                    self.side_open();
                }
            }
            None => {}
        }
    }

    fn press_page(&mut self, point: Point) {
        let now = Instant::now();
        let again = self
            .clicks
            .at
            .is_some_and(|(at, when)| at == point && now.duration_since(when) < DOUBLE_CLICK);
        self.clicks.count = if again { self.clicks.count % 3 + 1 } else { 1 };
        self.clicks.at = Some((point, now));
        self.drag = Some(Drag::Text);
        let count = self.clicks.count;
        let tab = self.tab_mut();
        if let (Some(sheets), View::Pages) = (&mut tab.sheets, tab.view) {
            sheets.marked = None;
            match count {
                2 => sheets.mark_word(point),
                3 => sheets.mark_paragraph(point),
                _ => {}
            }
            return;
        }
        let lines = &self.tab().layout.lines;
        self.selection = match self.clicks.count {
            2 => word_at(lines, point),
            3 => paragraph_at(lines, point),
            _ => None,
        };
    }

    fn dragged(&mut self, at: Cell) {
        match self.drag {
            Some(Drag::Scrollbar) => self.scroll_to_bar(at),
            Some(Drag::Text) => {
                let page = self.areas.page;
                if at.y <= page.y {
                    self.scroll_by(-1);
                } else if at.y + 1 >= page.bottom() {
                    self.scroll_by(1);
                }
                let head = self.point_at(at);
                let start = self.clicks.at.map_or(head, |(at, _)| at);
                let tab = self.tab_mut();
                if let (Some(sheets), View::Pages) = (&mut tab.sheets, tab.view) {
                    if start != head || sheets.marked.is_some() {
                        sheets.drag(start, head);
                    }
                    return;
                }
                let anchor = match (&self.selection, self.clicks.at) {
                    (Some(selection), _) => selection.anchor,
                    (None, Some((at, _))) => at,
                    (None, None) => head,
                };
                if anchor != head {
                    self.selection = Some(Selection { anchor, head });
                }
            }
            None => {}
        }
    }

    fn released(&mut self) {
        if self.drag.take() != Some(Drag::Text) {
            return;
        }
        if let Some(text) = self.selected_text() {
            if !text.is_empty() {
                let count = text.chars().count();
                let unit = if count == 1 {
                    "character"
                } else {
                    "characters"
                };
                self.copy(&text, &format!("{count} {unit}"));
            }
            return;
        }
        // A plain click: links act on release, so a drag can start on one.
        if let Some((point, _)) = self.clicks.at
            && let Some(link) = self.link_at(point)
        {
            self.act_on(Target::Link(link));
        } else if let Some((point, _)) = self.clicks.at {
            self.click_fold(point);
        }
    }

    fn selected_text(&self) -> Option<String> {
        let tab = self.tab();
        match (&tab.sheets, tab.view) {
            (Some(sheets), View::Pages) => sheets.marked.map(|_| sheets.marked_text()),
            _ => Some(self.selection?.text(&tab.layout.lines)),
        }
    }

    /// Clicking a details summary or a folded heading toggles it.
    fn click_fold(&mut self, point: Point) {
        let tab = self.tab();
        if tab.view != View::Rendered {
            return;
        }
        let Some(block) = tab.layout.block_at(point.line) else {
            return;
        };
        let first = tab.layout.blocks[block].start == point.line;
        if first && tab.has_fold_marker(block) {
            self.tab_mut().set_fold(block);
        }
    }

    fn hovered(&mut self, at: Cell) -> bool {
        let point = self.areas.page.contains(at).then(|| self.point_at(at));
        let found = point.and_then(|point| Some((point.line, self.link_at(point)?)));
        if self.hover.as_ref().map(|old| (old.line, old.link)) == found {
            return false;
        }
        self.hover = found.map(|(line, link)| Hover {
            line,
            link,
            note: self.note_for(link),
        });
        true
    }

    /// The footnote a link points at, laid out for a popover.
    fn note_for(&self, link: LinkRef) -> Vec<super::super::lines::Line> {
        let tab = self.tab();
        let block = match tab.destination(link) {
            Some(Destination::Link(LinkTarget::Anchor(anchor))) => {
                let at = tab.doc.anchors.get(&anchor);
                at.and_then(|at| tab.doc.blocks.get(*at))
                    .filter(|block| !matches!(block, Block::Details { .. }))
                    .cloned()
            }
            // Without a height it's the page that is meant, not a note on it.
            Some(Destination::Page {
                page,
                x,
                y: Some(y),
            }) => tab
                .sheets
                .as_ref()
                .and_then(|sheets| sheets.excerpt(page, x, y))
                .map(|text| Block::Paragraph(vec![Span::body(text)])),
            _ => None,
        };
        let Some(block) = block else {
            return Vec::new();
        };
        let note = RenderedDoc {
            blocks: vec![block],
            ..RenderedDoc::default()
        };
        let options = ComposeOptions {
            measure: NOTE_WIDTH,
            column: Column::Left,
            figures: &NoFigures,
            split_words: true,
            ..ComposeOptions::one_shot(NOTE_WIDTH + 4, ColorTier::TrueColor, self.glyphs)
        };
        compose(&note, &self.skin.theme, &options).lines
    }

    fn link_at(&self, point: Point) -> Option<LinkRef> {
        let tab = self.tab();
        if let (Some(sheets), View::Pages) = (&tab.sheets, tab.view) {
            let (page, index) = sheets.link_at(point)?;
            return Some(LinkRef::Page { page, index });
        }
        let line = tab.layout.lines.get(point.line)?;
        line.link_at(point.col).map(LinkRef::Text)
    }

    /// The document cell under a screen cell, clamped to the page. Below the
    /// last line means the end of it.
    fn point_at(&self, at: Cell) -> Point {
        let page = self.areas.page;
        let row = at.y.clamp(page.y, page.bottom().saturating_sub(1)) - page.y;
        let col = at.x.clamp(page.x, page.right().saturating_sub(1)) - page.x;
        let line = self.tab().scroll + usize::from(row);
        let last = self.tab().layout.lines.len().saturating_sub(1);
        if line > last {
            Point {
                line: last,
                col: usize::from(u16::MAX),
            }
        } else {
            Point {
                line,
                col: usize::from(col),
            }
        }
    }

    fn scroll_to_bar(&mut self, at: Cell) {
        let Rect { y, height, .. } = self.areas.bar;
        let row = usize::from(at.y.clamp(y, y + height.saturating_sub(1)) - y);
        let span = usize::from(height.saturating_sub(1)).max(1);
        self.glide = None;
        let tab = self.tab_mut();
        tab.scroll_to(tab.max_scroll() * row / span);
    }
}

impl Target {
    fn is_link(self) -> bool {
        matches!(self, Self::Link(_))
    }
}

/// Apply a key to a one-line text field. Returns whether the text changed.
pub(super) fn edit_text(text: &mut String, code: KeyCode, mods: KeyModifiers) -> bool {
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    match code {
        KeyCode::Char('u') if ctrl => text.clear(),
        KeyCode::Char('w') if ctrl => {
            let end = text.trim_end().rfind(' ').map_or(0, |at| at + 1);
            text.truncate(end);
        }
        KeyCode::Char(ch) if !ctrl && !mods.contains(KeyModifiers::ALT) => text.push(ch),
        KeyCode::Backspace => {
            text.pop();
        }
        _ => return false,
    }
    true
}

/// Labels for `count` hints, all the same length so none is a prefix of
/// another.
fn hint_labels(count: usize) -> Vec<String> {
    let mut length = 1;
    let mut capacity = HINT_KEYS.len();
    while capacity < count {
        length += 1;
        capacity *= HINT_KEYS.len();
    }
    (0..count)
        .map(|mut idx| {
            let mut label = vec![' '; length];
            for slot in label.iter_mut().rev() {
                *slot = char::from(HINT_KEYS[idx % HINT_KEYS.len()]);
                idx /= HINT_KEYS.len();
            }
            label.into_iter().collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_labels_are_unique_and_never_prefix_each_other() {
        assert_eq!(hint_labels(3), ["a", "s", "d"]);
        let many = hint_labels(40);
        assert!(many.iter().all(|label| label.len() == 2));
        let mut unique = many.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), many.len());
    }

    #[test]
    fn text_fields_edit_like_a_shell_prompt() {
        let mut text = "two words".to_string();
        assert!(edit_text(
            &mut text,
            KeyCode::Char('w'),
            KeyModifiers::CONTROL
        ));
        assert_eq!(text, "two ");
        assert!(edit_text(&mut text, KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(text, "two q");
        assert!(!edit_text(
            &mut text,
            KeyCode::Char('d'),
            KeyModifiers::CONTROL
        ));
        assert!(edit_text(
            &mut text,
            KeyCode::Char('u'),
            KeyModifiers::CONTROL
        ));
        assert_eq!(text, "");
    }
}
