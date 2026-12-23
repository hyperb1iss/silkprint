//! The interactive reader.
//!
//! Content is laid out by [`super::compose`] into the same lines the one-shot
//! output uses, and only the visible ones are drawn. Everything slow (images,
//! diagrams, file searches, network) runs on other threads and is picked up
//! between frames.

mod actions;
mod chrome;
mod colors;
mod diagrams;
mod docs;
mod editor;
mod figures;
mod files;
mod find;
mod finder;
mod input;
mod kitty;
mod links;
mod math;
mod placeholders;
mod select;
mod sheets;
mod tab;
mod text;
mod titles;
mod unlock;
mod view;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, IsTerminal as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event};
use ratatui::crossterm::event::{DisableBracketedPaste, EnableBracketedPaste, KeyEventKind};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
use ratatui::layout::Rect;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use ratatui_image::picker::{Picker, ProtocolType};

use crate::ThemeSource;
use crate::render::document::Document;
use crate::render::origin::DocumentOrigin;
use crate::render::pages::shield_panic_hook;
use crate::theme::ResolvedTheme;
use crate::warnings::WarningCollector;

use self::actions::{Chord, Keymap};
use self::chrome::Chrome;
use self::colors::Colorist;
use self::docs::{Closed, Stream, Watch};
use self::figures::{Cuttings, FigureContext, FigureStore, Progress};
use self::files::{Bookmark, Entry, bookmarks_from_config};
use self::finder::Finder;
use self::placeholders::Placeholders;
use self::select::{Point, Selection};
use self::tab::{LayoutKey, LinkRef, Opened, TabState, View};
use self::unlock::Unlock;
use super::caps::{self, ColorChoice, ColorTier, GlyphTier};
use super::compose::DEFAULT_MEASURE;
use super::config::{ReaderConfig, ReaderSettings};
use super::glyphs::Glyphs;
use super::lines::Line;
use super::palette::Palette;

pub use self::tab::Position;

/// Column widths `w` steps through. The last one means "as wide as it gets".
const MEASURES: [usize; 4] = [72, DEFAULT_MEASURE, 120, usize::MAX];
/// How long a page jump takes to settle. Long enough to see which way the text
/// went, short enough to never wait for.
const GLIDE: Duration = Duration::from_millis(110);
const TOAST: Duration = Duration::from_secs(4);
/// How long opening a document waits for its images before showing it anyway.
const FIGURE_PATIENCE: Duration = Duration::from_millis(120);
/// The same for reading the text of a PDF where its pages can't be shown.
const TEXT_PATIENCE: Duration = Duration::from_millis(250);
/// The same for code colors, which can follow without moving anything.
const COLOR_PATIENCE: Duration = Duration::from_millis(40);
/// How long a jump to other pages waits for them before showing empty paper.
const PAGE_PATIENCE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub struct TerminalTuiOptions {
    pub color: ColorChoice,
    pub glyph_override: Option<GlyphTier>,
    pub images: bool,
    pub base_dir: Option<PathBuf>,
    pub watch_path: Option<PathBuf>,
    pub origin: Option<DocumentOrigin>,
    /// What opened the document, to open the next version of it as well.
    pub password: Option<String>,
    pub font_dirs: Vec<PathBuf>,
    pub settings: Option<ReaderSettings>,
    /// Keep reading the document from standard input while showing it.
    pub stream_stdin: bool,
    /// Open on a directory: its README, with the files alongside.
    pub browse: Option<PathBuf>,
}

impl Default for TerminalTuiOptions {
    fn default() -> Self {
        Self {
            color: ColorChoice::Auto,
            glyph_override: None,
            images: true,
            base_dir: None,
            watch_path: None,
            origin: None,
            password: None,
            font_dirs: Vec::new(),
            settings: None,
            stream_stdin: false,
            browse: None,
        }
    }
}

/// Launch the interactive reader and run it until the user quits.
pub fn run(
    document: Document,
    theme: ResolvedTheme,
    theme_name: &str,
    options: TerminalTuiOptions,
) -> io::Result<()> {
    // Ask the terminal about graphics before taking over the screen. No answer
    // (or `--no-images`) means text only.
    let picker = options.images.then(query_graphics).flatten();
    let shows_pictures = picker
        .as_ref()
        .is_some_and(|picker| picker.protocol_type() != ProtocolType::Halfblocks);
    let colors = caps::reader_color(options.color, shows_pictures);
    let settings = options
        .settings
        .clone()
        .unwrap_or_else(super::config::load_settings);
    let landing = options
        .browse
        .as_deref()
        .and_then(docs::landing_document)
        .and_then(|path| Closed::file(&path).open(None).ok());
    let origin = options.origin.map(|origin| match origin {
        DocumentOrigin::Local(path) => DocumentOrigin::Local(docs::absolute(&path)),
        remote @ DocumentOrigin::Remote(_) => remote,
    });
    let mut app = App::new(
        landing.unwrap_or(Opened {
            document,
            origin: origin.clone(),
            path: options.watch_path.as_deref().map(docs::absolute),
            base_dir: options.base_dir.as_deref().map(docs::absolute),
        }),
        Look {
            theme,
            theme_name: theme_name.to_string(),
            glyphs: options.glyph_override.unwrap_or(GlyphTier::NerdFont),
            font_dirs: options.font_dirs,
        },
        settings,
        picker,
    );
    if let Some(password) = options.password {
        app.passwords.insert(origin, password);
    }
    if options.stream_stdin {
        app.stream = Some(Stream::stdin());
    }
    app.restore_session(super::config::load_session(), options.browse.as_deref());
    if let Some(dir) = options.browse {
        app.start_browsing(&dir);
    }

    let preferences = app.reader_config();
    app.colors = colors;
    // We decide about colors. Without any, the terminal couldn't tell which
    // picture goes where, and nothing could be marked.
    ratatui::crossterm::style::force_color_output(true);
    let mut terminal = ratatui::init();
    quiet_other_threads();
    shield_panic_hook();
    app.signals = Signals::listen();
    let modes = InputModes::enable();
    let result = modes.and_then(|_modes| app.run_loop(&mut terminal));
    // Several readers are often open at once. One that changed nothing must
    // not undo what another one saved.
    if app.reader_config() != preferences {
        super::config::save(&app.reader_config());
    }
    app.save_session();
    if ratatui::try_restore().is_err() {
        // The window was closed. Dropping this would show the cursor again,
        // and panic because there's nobody to tell that it failed.
        std::mem::forget(terminal);
        return Ok(());
    }
    result
}

fn query_graphics() -> Option<Picker> {
    let options = QueryStdioOptions {
        #[cfg(not(windows))]
        stdio: QueryStdioOptions::stdio_dev_tty().ok(),
        ..QueryStdioOptions::default()
    };
    // The query leaves the terminal raw when there's no answer. This puts it
    // back the way it was.
    let raw = ratatui::crossterm::terminal::enable_raw_mode().is_ok();
    let picker = Picker::from_query_stdio_with_options(options).ok();
    if raw {
        let _ = ratatui::crossterm::terminal::disable_raw_mode();
    }
    picker
}

/// ratatui's panic hook leaves the alternate screen, which is right when the
/// reader dies and wrong when a worker gave up on one bad image.
fn quiet_other_threads() {
    let previous = std::panic::take_hook();
    let reader = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == reader {
            previous(info);
        }
    }));
}

/// Requests from outside to stop: `kill`, or the terminal's window closing.
/// Quitting as usual restores the terminal and saves how far things were read.
#[derive(Default)]
struct Signals {
    stop: Arc<AtomicBool>,
}

impl Signals {
    fn listen() -> Self {
        let signals = Self::default();
        #[cfg(unix)]
        {
            use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
            use signal_hook::flag;
            for signal in [SIGHUP, SIGTERM] {
                // The second one doesn't wait.
                let stop = || Arc::clone(&signals.stop);
                let _ = flag::register_conditional_shutdown(signal, 1, stop());
                let _ = flag::register(signal, stop());
            }
            // The reader sees Ctrl-C as a key. As a signal, it's meant for the
            // editor that has the terminal at the moment.
            let _ = flag::register(SIGINT, Arc::default());
        }
        signals
    }

    fn stop(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// The terminal that keys come from. When its window closes, crossterm asks it
/// for more over and over and never returns, so look first.
struct Keyboard {
    #[cfg(unix)]
    tty: Option<std::fs::File>,
}

impl Keyboard {
    fn open() -> Self {
        Self {
            #[cfg(unix)]
            tty: {
                use std::os::fd::AsFd as _;
                let stdin = io::stdin();
                if stdin.is_terminal() {
                    stdin.as_fd().try_clone_to_owned().map(Into::into).ok()
                } else {
                    std::fs::File::open("/dev/tty").ok()
                }
            },
        }
    }

    /// Wait for something to happen, at most this long. Returns whether the
    /// terminal is still there.
    fn wait(&self, patience: Duration) -> bool {
        #[cfg(unix)]
        if let Some(tty) = &self.tty {
            use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
            use std::os::fd::AsFd as _;

            let mut fds = [PollFd::new(tty.as_fd(), PollFlags::POLLIN)];
            let timeout = PollTimeout::try_from(patience).unwrap_or(PollTimeout::MAX);
            // Interrupted, most likely by a signal that the window changed size.
            if poll(&mut fds, timeout).is_err() {
                return true;
            }
            let state = fds[0].revents().unwrap_or(PollFlags::empty());
            if state.intersects(PollFlags::POLLHUP | PollFlags::POLLERR) {
                return false;
            }
            // macOS can't poll /dev/tty.
            if !state.contains(PollFlags::POLLNVAL) {
                return true;
            }
        }
        let _ = event::poll(patience);
        true
    }
}

/// Mouse capture and bracketed paste, undone on drop.
struct InputModes;

impl InputModes {
    fn enable() -> io::Result<Self> {
        execute!(io::stdout(), EnableMouseCapture, EnableBracketedPaste)?;
        Ok(Self)
    }
}

impl Drop for InputModes {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
    }
}

/// How the reader should look when it starts.
struct Look {
    theme: ResolvedTheme,
    theme_name: String,
    glyphs: GlyphTier,
    font_dirs: Vec<PathBuf>,
}

/// A theme with everything derived from it.
#[derive(Clone)]
struct Skin {
    theme: Arc<ResolvedTheme>,
    key: u64,
    /// `None` for a theme loaded from a file.
    name: Option<String>,
    palette: Palette,
}

impl Skin {
    fn new(theme: ResolvedTheme, name: Option<String>) -> Self {
        let mut hasher = DefaultHasher::new();
        format!("{:?}", theme.tokens).hash(&mut hasher);
        theme.tmtheme_xml.hash(&mut hasher);
        Self {
            palette: Palette::new(&theme),
            key: hasher.finish(),
            name,
            theme: Arc::new(theme),
        }
    }

    fn builtin(name: &str) -> Self {
        Self::new(load_theme_or_default(name), Some(name.to_string()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Contents,
    Files,
}

/// The file sidebar: one directory at a time.
#[derive(Default)]
struct FileList {
    root: PathBuf,
    entries: Vec<Entry>,
    selected: usize,
    offset: usize,
}

struct Toast {
    text: String,
    error: bool,
    until: Instant,
}

/// A scroll in progress.
struct Glide {
    from: usize,
    to: usize,
    start: Instant,
}

impl Glide {
    fn at(&self, now: Instant) -> usize {
        let t = now.duration_since(self.start).as_secs_f64() / GLIDE.as_secs_f64();
        let eased = 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3);
        let span = f64::from(u32::try_from(self.from.abs_diff(self.to)).unwrap_or(u32::MAX));
        let moved = rounded(span * eased);
        if self.to >= self.from {
            self.from + moved
        } else {
            self.from.saturating_sub(moved)
        }
    }

    fn done(&self, now: Instant) -> bool {
        now.duration_since(self.start) >= GLIDE
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions
)]
fn rounded(value: f64) -> usize {
    value.round().max(0.0) as usize
}

/// Letters over links or code blocks, waiting to be typed.
struct Hints {
    marks: Vec<Mark>,
    typed: String,
}

struct Mark {
    label: String,
    at: Point,
    target: Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Link(LinkRef),
    Code(usize),
}

/// A link under the mouse.
struct Hover {
    line: usize,
    link: LinkRef,
    /// A footnote's text, laid out to show beside it.
    note: Vec<Line>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drag {
    Text,
    Scrollbar,
}

#[derive(Default)]
struct Clicks {
    at: Option<(Point, Instant)>,
    count: u8,
}

/// Where things were last drawn, for the mouse.
#[derive(Default)]
struct Areas {
    page: Rect,
    bar: Rect,
    side: Option<Rect>,
    side_rows: Rect,
    side_heads: Vec<(Rect, Side)>,
    tabs: Vec<(Rect, usize)>,
}

// Each flag is its own switch; no two of them make up one state.
#[allow(clippy::struct_excessive_bools)]
struct App {
    tabs: Vec<TabState>,
    active: usize,

    skin: Skin,
    chrome: Chrome,
    /// The last built-in theme chosen, remembered across custom themes.
    saved_theme: Option<String>,
    glyphs: Glyphs,
    measure: usize,
    /// Whether PDFs keep their own colors.
    original_colors: bool,
    motion: bool,
    colors: ColorTier,
    font_dirs: Arc<[PathBuf]>,
    figures: FigureStore,
    placeholders: Placeholders,
    colorist: Colorist,
    /// Set when a document was just opened: its first frame may wait briefly
    /// for images.
    fresh: bool,
    page_patience: Duration,

    side: Option<Side>,
    /// Whether the contents belong on screen when the files don't take their
    /// place.
    contents: bool,
    side_focused: bool,
    files: FileList,
    outline_offset: usize,
    /// The sidebar was scrolled by hand, so it stops following the page until
    /// the page moves again.
    side_scrolled: bool,

    keymap: Keymap,
    pending: Vec<Chord>,
    finder: Option<Finder>,
    /// The theme to go back to if the theme finder is dismissed.
    previous_skin: Option<Skin>,
    /// Typing a search; holds the scroll position it started from.
    searching: Option<usize>,
    unlock: Option<Unlock>,
    /// Passwords of the documents opened with one.
    passwords: HashMap<Option<DocumentOrigin>, String>,
    hints: Option<Hints>,
    /// The first row shown of the list of keys, while it's open.
    help: Option<usize>,
    hover: Option<Hover>,
    selection: Option<Selection>,
    drag: Option<Drag>,
    clicks: Clicks,
    /// Puts text on the system clipboard.
    clipboard: fn(&str) -> io::Result<()>,
    toast: Option<Toast>,
    glide: Option<Glide>,

    bookmarks: Vec<Bookmark>,
    /// Reading positions from this session, most recent first.
    positions: Vec<super::config::SavedPosition>,
    /// Reading positions from earlier ones.
    remembered: Vec<super::config::SavedPosition>,
    watch: Watch,
    stream: Option<Stream>,
    /// Whether the reader was opened on a directory, and so remembers its tabs.
    browsing: bool,
    areas: Areas,
    signals: Signals,
    /// The screen was used by something else and must be redrawn in full.
    repaint: bool,
    quit: bool,
}

impl App {
    fn new(opened: Opened, look: Look, settings: ReaderSettings, picker: Option<Picker>) -> Self {
        let builtin = crate::theme::builtin::list_themes()
            .iter()
            .any(|info| info.name == look.theme_name);
        let skin = Skin::new(look.theme, builtin.then_some(look.theme_name));
        let piped = opened
            .origin
            .is_none()
            .then(|| Stream::ended(opened.document.clone()));
        let tab = TabState::new(opened);
        let contents = settings.reader.outline.unwrap_or(tab.outline().len() > 1);
        let measure =
            settings
                .user
                .measure
                .or(settings.reader.measure)
                .map_or(DEFAULT_MEASURE, |cols| match cols {
                    0 => usize::MAX,
                    cols => usize::from(cols),
                });
        let mut app = Self {
            tabs: vec![tab],
            active: 0,
            chrome: Chrome::new(&skin.palette),
            skin,
            saved_theme: settings.reader.theme,
            glyphs: Glyphs::new(look.glyphs),
            measure,
            original_colors: settings.reader.original_colors.unwrap_or(false),
            motion: settings.user.motion.unwrap_or(true),
            colors: ColorTier::TrueColor,
            font_dirs: look.font_dirs.into(),
            colorist: Colorist::new(),
            figures: FigureStore::new(picker),
            placeholders: Placeholders::default(),
            fresh: true,
            page_patience: PAGE_PATIENCE,
            side: contents.then_some(Side::Contents),
            contents,
            side_focused: false,
            files: FileList::default(),
            outline_offset: 0,
            side_scrolled: false,
            keymap: Keymap::new(&settings.user.keybindings),
            pending: Vec::new(),
            finder: None,
            previous_skin: None,
            searching: None,
            unlock: None,
            passwords: HashMap::new(),
            hints: None,
            help: None,
            hover: None,
            selection: None,
            drag: None,
            clicks: Clicks::default(),
            clipboard: text::copy_osc52,
            toast: None,
            glide: None,
            bookmarks: bookmarks_from_config(&settings.user.bookmarks),
            positions: Vec::new(),
            remembered: Vec::new(),
            watch: Watch::default(),
            stream: piped,
            browsing: false,
            signals: Signals::default(),
            areas: Areas::default(),
            repaint: false,
            quit: false,
        };
        app.watch_tabs();
        app
    }

    fn tab(&self) -> &TabState {
        &self.tabs[self.active]
    }

    fn tab_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active]
    }

    // ─── Event loop ──────────────────────────────────────────────

    fn run_loop(&mut self, terminal: &mut ratatui::DefaultTerminal) -> io::Result<()> {
        let keyboard = Keyboard::open();
        let mut stale = true;
        while !self.quit && !self.signals.stop() {
            stale |= self.tick(Instant::now());
            if std::mem::take(&mut self.repaint) {
                terminal.clear()?;
                stale = true;
            }
            if stale {
                execute!(io::stdout(), BeginSynchronizedUpdate)?;
                let drawn = terminal.draw(|frame| self.draw(frame)).map(|_| ());
                execute!(io::stdout(), EndSynchronizedUpdate)?;
                drawn?;
                stale = false;
            }
            // Take every waiting event before drawing again, so a fast wheel
            // never builds a backlog of frames.
            let mut wait = self.patience(Instant::now());
            while !self.quit {
                if !keyboard.wait(wait) {
                    return Ok(());
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
                stale |= self.on_event(&event::read()?);
                wait = Duration::ZERO;
            }
        }
        Ok(())
    }

    fn on_event(&mut self, event: &Event) -> bool {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                self.on_key(key.code, key.modifiers);
                true
            }
            Event::Mouse(mouse) => self.on_mouse(*mouse),
            Event::Paste(text) => {
                self.on_paste(text);
                true
            }
            Event::Resize(..) => true,
            _ => false,
        }
    }

    /// Pick up background results and advance anything animated. Returns
    /// whether the screen is out of date.
    fn tick(&mut self, now: Instant) -> bool {
        let Progress { layout, paint } = self.figures.poll();
        if layout {
            self.invalidate_layouts();
        }
        let mut stale = layout || paint;
        let colored = self.colorist.poll();
        for tab in &mut self.tabs {
            stale |= tab.color(&colored);
        }
        stale |= self.finder.as_mut().is_some_and(Finder::poll);
        stale |= self.reload_changed();
        stale |= self.take_stream(now);
        stale |= self.take_fetches();
        stale |= self.take_made(Duration::ZERO);
        for tab in &mut self.tabs {
            stale |= tab.poll_search();
        }
        if self.toast.as_ref().is_some_and(|toast| toast.until <= now) {
            self.toast = None;
            stale = true;
        }
        if let Some(glide) = self.glide.take() {
            let line = glide.at(now);
            if !glide.done(now) {
                self.glide = Some(glide);
            }
            self.tab_mut().scroll_to(line);
            stale = true;
        }
        stale
    }

    fn is_streaming(&self) -> bool {
        self.stream.as_ref().is_some_and(Stream::is_open)
    }

    /// How long the loop may sleep before something needs attention.
    fn patience(&self, now: Instant) -> Duration {
        if self.glide.is_some() || self.figures.busy() || self.colorist.busy() {
            return Duration::from_millis(8);
        }
        if self.tab().is_making() || self.tab().is_searching() {
            return Duration::from_millis(16);
        }
        let fetching = self.tabs.iter().any(|tab| tab.fetch.is_some());
        if self.finder.is_some() || self.is_streaming() || fetching {
            return docs::STREAM_PATIENCE;
        }
        let idle = Duration::from_millis(250);
        self.toast.as_ref().map_or(idle, |toast| {
            toast.until.saturating_duration_since(now).min(idle)
        })
    }

    // ─── Layout ──────────────────────────────────────────────────

    fn figure_context(&self) -> Arc<FigureContext> {
        let tab = self.tab();
        let pages = tab.sheets.as_ref().filter(|_| tab.came_as_pages());
        Arc::new(FigureContext {
            cuttings: pages.map(|sheets| Cuttings {
                doc: sheets.doc.clone(),
                id: sheets.id,
                figures: Arc::clone(&sheets.figures),
                paper: self.paper(sheets),
            }),
            base_dir: self.tab().base_dir.clone(),
            assets: tab.assets.clone(),
            theme: Arc::clone(&self.skin.theme),
            theme_key: self.skin.key,
            font_dirs: Arc::clone(&self.font_dirs),
            page: self.skin.palette.page,
            cell: self.figures.cell(),
        })
    }

    /// Pick up documents that were turned into text or pages.
    fn take_made(&mut self, patience: Duration) -> bool {
        let context = self.figure_context();
        let mut complaint = None;
        let mut arrived = false;
        for (idx, tab) in self.tabs.iter_mut().enumerate() {
            let patience = if idx == self.active {
                patience
            } else {
                Duration::ZERO
            };
            if let Some(result) = tab.take_made(patience, &context) {
                arrived = true;
                complaint = result.err().or(complaint);
            }
        }
        if let Some(message) = complaint {
            self.complain(message);
        }
        arrived
    }

    fn ensure_layout(&mut self, width: u16, height: u16) {
        let shows_pages = self.figures.shows_pages();
        let context = self.figure_context();
        self.tab_mut().keep_up(shows_pages, &context);
        if self.fresh && self.tab().view == View::Pages && !shows_pages {
            self.take_made(TEXT_PATIENCE);
        }
        let key = LayoutKey {
            width: usize::from(width),
            height: usize::from(height),
            measure: self.measure,
            theme: self.skin.key,
        };
        let glyphs = self.glyphs;
        let tab = &mut self.tabs[self.active];
        if self.fresh {
            self.colorist.want(tab.uncolored());
            tab.color(&self.colorist.settle(COLOR_PATIENCE));
        }
        let selected = self
            .selection
            .map(|selection| (selection, selection.text(&tab.layout.lines)));
        // A jump into a folded section unfolds it, which needs another pass.
        for _ in 0..3 {
            if !tab.ensure_layout(key, &context, &mut self.figures, glyphs) {
                break;
            }
            self.hover = None;
            self.hints = None;
            // Keep a selection that still covers the same text.
            self.selection = selected
                .as_ref()
                .filter(|(selection, text)| selection.text(&tab.layout.lines) == *text)
                .map(|(selection, _)| *selection);
            self.colorist.want(tab.uncolored());
        }
        if std::mem::take(&mut self.fresh)
            && self.figures.loading()
            && self.figures.settle(FIGURE_PATIENCE).layout
        {
            tab.invalidate();
            tab.ensure_layout(key, &context, &mut self.figures, glyphs);
        }
    }

    fn invalidate_layouts(&mut self) {
        for tab in &mut self.tabs {
            tab.invalidate();
        }
    }

    fn set_skin(&mut self, skin: Skin) {
        self.chrome = Chrome::new(&skin.palette);
        self.skin = skin;
    }

    // ─── Scrolling ───────────────────────────────────────────────

    /// Scroll by lines, right now.
    fn scroll_by(&mut self, delta: isize) {
        self.side_scrolled = false;
        self.glide = None;
        let tab = self.tab_mut();
        tab.scroll_to(tab.scroll.saturating_add_signed(delta));
    }

    /// Scroll by lines, easing in. Repeated presses add up.
    fn glide_by(&mut self, delta: isize) {
        let from = self.glide.as_ref().map_or(self.tab().scroll, |g| g.to);
        self.glide_to(from.saturating_add_signed(delta));
    }

    fn glide_to(&mut self, line: usize) {
        self.side_scrolled = false;
        let tab = &mut self.tabs[self.active];
        let to = line.min(tab.max_scroll());
        if !self.motion || to == tab.scroll {
            self.glide = None;
            tab.scroll_to(to);
            return;
        }
        // A long jump only plays its last screen: enough to see the direction.
        let reach = tab.height;
        let from = if to > tab.scroll {
            tab.scroll.max(to.saturating_sub(reach))
        } else {
            tab.scroll.min(to + reach)
        };
        self.glide = Some(Glide {
            from,
            to,
            start: Instant::now(),
        });
    }

    /// Run something that moves the tab's scroll position, and ease into where
    /// it ended up.
    fn move_with<T>(&mut self, action: impl FnOnce(&mut TabState) -> T) -> T {
        let shown = self.tab().scroll;
        // Decide from where an unfinished glide was going, not from wherever
        // it happens to be.
        if let Some(glide) = self.glide.take() {
            self.tab_mut().scroll_to(glide.to);
        }
        let result = action(self.tab_mut());
        let after = self.tab().scroll;
        self.tab_mut().scroll = shown;
        self.glide_to(after);
        result
    }

    // ─── Messages ────────────────────────────────────────────────

    fn say(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            error: false,
            until: Instant::now() + TOAST,
        });
    }

    fn complain(&mut self, text: impl Into<String>) {
        self.say(text);
        if let Some(toast) = &mut self.toast {
            toast.error = true;
        }
    }

    // ─── Preferences ─────────────────────────────────────────────

    fn reader_config(&self) -> ReaderConfig {
        let glyphs = match self.glyphs.tier() {
            GlyphTier::NerdFont => "nerdfont",
            GlyphTier::Unicode => "unicode",
            GlyphTier::Ascii => "ascii",
        };
        ReaderConfig {
            theme: self.skin.name.clone().or_else(|| self.saved_theme.clone()),
            outline: Some(self.contents),
            glyphs: Some(glyphs.to_string()),
            measure: Some(u16::try_from(self.measure).unwrap_or(0)),
            original_colors: Some(self.original_colors),
        }
    }
}

fn load_theme_or_default(name: &str) -> ResolvedTheme {
    let load = |name: &str| {
        let source = ThemeSource::BuiltIn(name.to_string());
        crate::theme::load_theme(&source, &mut WarningCollector::new()).ok()
    };
    load(name)
        .or_else(|| load("silk-light"))
        .unwrap_or_else(|| ResolvedTheme {
            tokens: crate::theme::tokens::ThemeTokens::default(),
            tmtheme_xml: String::new(),
        })
}
