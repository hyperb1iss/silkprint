//! The reader driven the way a person drives it: keys and mouse in, screen
//! out.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::sync::mpsc::channel;

use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::style::Color;

use ratatui_image::picker::ProtocolType;

use super::actions::ACTIONS;
use super::finder::Kind;
use super::tab::View;
use super::*;
use crate::render::terminal::config::{ReaderSession, SavedPosition, UserConfig};
use crate::render::terminal::lines::{FigureSource, Line};
use crate::render::terminal::model::Rgb;

mod documents;
mod pages;

struct Reader {
    app: App,
    terminal: Terminal<TestBackend>,
}

fn opened(body: &str) -> Opened {
    Opened {
        document: Document::markdown(body),
        origin: None,
        path: None,
        base_dir: None,
    }
}

fn settings() -> ReaderSettings {
    ReaderSettings {
        user: UserConfig {
            motion: Some(false),
            ..UserConfig::default()
        },
        ..ReaderSettings::default()
    }
}

impl Reader {
    fn with(document: Opened, settings: ReaderSettings, picker: Option<Picker>) -> Self {
        let look = Look {
            theme: load_theme_or_default("silk-dark"),
            theme_name: "silk-dark".to_string(),
            glyphs: GlyphTier::Unicode,
            font_dirs: Vec::new(),
        };
        let mut reader = Self {
            app: App::new(document, look, settings, picker),
            terminal: Terminal::new(TestBackend::new(100, 24)).expect("terminal"),
        };
        // Leave the clipboard of whoever is running the tests alone.
        reader.app.clipboard = |_| Ok(());
        // A slow computer draws for longer than this between two clicks.
        reader.app.double_click = Duration::from_secs(60);
        reader.draw();
        reader
    }

    fn body(body: &str) -> Self {
        Self::with(opened(body), settings(), None)
    }

    fn file(path: &Path) -> Self {
        Self::with(
            docs::Closed::file(path).open(None).expect("readable"),
            settings(),
            None,
        )
    }

    fn resize(mut self, width: u16, height: u16) -> Self {
        self.terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        self.draw();
        self
    }

    fn draw(&mut self) {
        self.app.tick(Instant::now());
        let app = &mut self.app;
        self.terminal.draw(|frame| app.draw(frame)).expect("draw");
    }

    /// Press keys written as in the config file, separated by spaces.
    fn press(&mut self, keys: &str) -> &mut Self {
        for key in keys.split_whitespace() {
            let (code, mods) = match key {
                "enter" => (KeyCode::Enter, KeyModifiers::NONE),
                "esc" => (KeyCode::Esc, KeyModifiers::NONE),
                "tab" => (KeyCode::Tab, KeyModifiers::NONE),
                "backspace" => (KeyCode::Backspace, KeyModifiers::NONE),
                "down" => (KeyCode::Down, KeyModifiers::NONE),
                "space" => (KeyCode::Char(' '), KeyModifiers::NONE),
                _ => match key.strip_prefix("ctrl-") {
                    Some(key) => (
                        KeyCode::Char(key.chars().next().expect("key")),
                        KeyModifiers::CONTROL,
                    ),
                    None => (
                        KeyCode::Char(key.chars().next().expect("key")),
                        KeyModifiers::NONE,
                    ),
                },
            };
            self.app.on_key(code, mods);
            self.draw();
        }
        self
    }

    fn type_text(&mut self, text: &str) -> &mut Self {
        for ch in text.chars() {
            self.app.on_key(KeyCode::Char(ch), KeyModifiers::NONE);
        }
        self.draw();
        self
    }

    fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) -> &mut Self {
        self.app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
        self.draw();
        self
    }

    fn click(&mut self, at: (u16, u16)) -> &mut Self {
        self.mouse(MouseEventKind::Down(MouseButton::Left), at)
            .mouse(MouseEventKind::Up(MouseButton::Left), at)
    }

    fn rows(&self) -> Vec<String> {
        let buffer = self.terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect()
    }

    fn screen(&self) -> String {
        self.rows().join("\n")
    }

    /// The screen without the sidebar and the status line.
    fn screen_page(&self) -> String {
        let page = self.app.areas.page;
        let buffer = self.terminal.backend().buffer();
        page.rows()
            .flat_map(|row| row.columns().chain([Rect::default()]))
            .map(|cell| match cell.as_size() {
                size if size.width == 0 => "\n",
                _ => buffer[(cell.x, cell.y)].symbol(),
            })
            .collect()
    }

    /// Where `text` is drawn on the page (not in the sidebar or status line).
    fn find(&self, text: &str) -> (u16, u16) {
        let page = self.app.areas.page;
        self.rows()
            .iter()
            .enumerate()
            .filter(|(y, _)| (usize::from(page.y)..usize::from(page.bottom())).contains(y))
            .find_map(|(y, row)| {
                let skip = usize::from(page.x);
                let shown: String = row.chars().skip(skip).collect();
                let at = shown[..shown.find(text)?].chars().count() + skip;
                Some((u16::try_from(at).ok()?, u16::try_from(y).ok()?))
            })
            .unwrap_or_else(|| panic!("{text:?} is not on the page:\n{}", self.screen()))
    }

    fn colors(&self, at: (u16, u16)) -> (Color, Color) {
        let cell = &self.terminal.backend().buffer()[at];
        (cell.fg, cell.bg)
    }

    /// Run ticks until `done`, for things that happen on other threads.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
            self.draw();
        }
    }

    fn toast(&self) -> &str {
        self.app.toast.as_ref().map_or("", |toast| &toast.text)
    }
}

fn long_document(sections: usize) -> String {
    use std::fmt::Write as _;
    let mut body = "# Title\n\n".to_string();
    for idx in 0..sections {
        let _ = write!(body, "## Section {idx}\n\nBody of section {idx}.\n\n");
    }
    body
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, body) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, body).expect("write");
    }
    dir
}

// ─── Drawing ─────────────────────────────────────────────────────

#[test]
fn shows_the_document_with_contents_and_status() {
    let reader = Reader::body("# Title\n\nSome **bold** text.\n\n## Section\n\n- a\n- b\n");
    let screen = reader.screen();
    for text in ["contents", "files", "Some bold text.", "Section", "Title"] {
        assert!(screen.contains(text), "{text:?} missing from:\n{screen}");
    }
}

#[test]
fn survives_every_size() {
    let body = format!("{}\n\n| a | b |\n|---|---|\n| 1 | 2 |\n", long_document(4));
    for (width, height) in [
        (1, 1),
        (3, 2),
        (8, 4),
        (20, 6),
        (40, 10),
        (84, 12),
        (300, 90),
    ] {
        let mut reader = Reader::body(&body).resize(width, height);
        reader.press("? esc : esc / T enter f esc o e t esc G g g");
    }
}

#[test]
fn the_list_of_keys_scrolls_where_it_does_not_fit() {
    let mut reader = Reader::body("# Title\n").resize(80, 24);
    reader.press("?");
    let last = ACTIONS.last().expect("actions").label;
    assert!(!reader.screen().contains(last), "make the window smaller");
    assert!(reader.screen().contains("more with j"));
    reader.press("j j j j j j j j j j j j j j j j");
    assert!(reader.screen().contains(last), "{}", reader.screen());
    // One step back is one step back, however often it was pressed.
    reader.press("k k k k k k k k k k k k k k k k");
    assert!(reader.screen().contains(ACTIONS[0].label));
    reader.press("x");
    assert!(reader.app.help.is_none());
}

#[test]
fn everything_sits_on_the_theme_background() {
    let mut reader = Reader::body("# Title\n\nSome `code` and text.\n");
    let buffer = reader.terminal.backend().buffer();
    assert!(buffer.content.iter().all(|cell| cell.bg != Color::Reset));
    let before = reader.colors((99, 10));
    reader.app.set_skin(Skin::builtin("silk-light"));
    reader.draw();
    assert_ne!(reader.colors((99, 10)), before);
}

#[test]
fn without_colors_only_brightness_is_left() {
    let mut reader = Reader::body("# Title\n\nSome `code` and a word.\n");
    reader.app.colors = ColorTier::None;
    reader.press("/ w o r d enter");
    let buffer = reader.terminal.backend().buffer();
    let is_gray = |color| matches!(color, Color::Rgb(r, g, b) if r == g && g == b);
    let all = buffer.content.iter().flat_map(|cell| [cell.fg, cell.bg]);
    assert!(
        all.clone()
            .all(|color| is_gray(color) || color == Color::Reset)
    );
    let (word, title) = (reader.find("word"), reader.find("Title"));
    assert_ne!(
        reader.colors(word).1,
        reader.colors(title).1,
        "a mark shows"
    );
}

#[test]
fn few_colors_leave_everything_readable() {
    let body = "# Title\n\nSome `code`, [a link](b.md) and a word.\n\n> quoted\n";
    for name in ["silk-dark", "silk-light", "matrix", "solarized-dark"] {
        for tier in [ColorTier::Ansi16, ColorTier::Ansi256] {
            let mut reader = Reader::body(body);
            reader.app.colors = tier;
            reader.app.set_skin(Skin::builtin(name));
            reader.draw();
            for cell in &reader.terminal.backend().buffer().content {
                assert!(matches!(cell.bg, Color::Indexed(_)), "{:?}", cell.bg);
                assert!(cell.symbol() == " " || cell.fg != cell.bg, "{name}");
            }
        }
    }
}

#[test]
fn narrow_windows_give_the_page_everything() {
    let mut reader = Reader::body(&long_document(3)).resize(60, 20);
    assert!(!reader.screen().contains("contents"));
    // Asking for the sidebar shows it anyway.
    reader.press("tab");
    assert!(reader.screen().contains("contents"));
}

#[test]
fn documents_longer_than_sixty_five_thousand_lines_reach_their_end() {
    let body = format!("{}\n\nthe very end\n", "line\n\n".repeat(40_000));
    let mut reader = Reader::body(&body);
    reader.press("G");
    assert!(reader.app.tab().scroll > usize::from(u16::MAX));
    reader.find("the very end");
}

// ─── Moving around ───────────────────────────────────────────────

#[test]
fn scrolling_stops_at_both_ends() {
    let mut reader = Reader::body(&long_document(20));
    reader.press("k");
    assert_eq!(reader.app.tab().scroll, 0);
    reader.press("G j j");
    let tab = reader.app.tab();
    assert_eq!(tab.scroll, tab.max_scroll());
    reader.press("g g");
    assert_eq!(reader.app.tab().scroll, 0);
}

#[test]
fn heading_keys_step_through_sections() {
    let mut reader = Reader::body(&long_document(20));
    reader.press("] ] ] ] ] ]");
    assert_eq!(reader.app.tab().breadcrumbs(), ["Title", "Section 2"]);
    reader.press("[ [");
    assert_eq!(reader.app.tab().breadcrumbs(), ["Title", "Section 1"]);
}

#[test]
fn page_jumps_glide_to_exactly_where_they_should_land() {
    let mut reader = Reader::body(&long_document(40));
    reader.app.motion = true;
    let start = Instant::now();
    reader.app.run(super::actions::Action::Bottom);
    reader.app.tick(start + GLIDE / 2);
    let midway = reader.app.tab().scroll;
    reader.app.tick(start + GLIDE * 4);
    let tab = reader.app.tab();
    assert!(midway < tab.max_scroll());
    assert_eq!(tab.scroll, tab.max_scroll());
    assert!(reader.app.glide.is_none());
}

#[test]
fn the_contents_follow_the_page() {
    let mut reader = Reader::body(&long_document(60));
    reader.press("G");
    let sidebar: Vec<String> = reader
        .rows()
        .iter()
        .map(|row| row.chars().take(20).collect())
        .collect();
    assert!(sidebar.iter().any(|row| row.contains("Section 59")));
}

#[test]
fn choosing_a_heading_in_the_sidebar_goes_there() {
    let mut reader = Reader::body(&long_document(20));
    reader.press("tab j j j enter");
    assert_eq!(reader.app.tab().breadcrumbs(), ["Title", "Section 2"]);
    assert!(!reader.app.side_focused);
}

#[test]
fn the_wheel_scrolls_and_the_scrollbar_drags() {
    let mut reader = Reader::body(&long_document(40));
    let page = reader.app.areas.page;
    reader.mouse(MouseEventKind::ScrollDown, (page.x + 5, 5));
    assert_eq!(reader.app.tab().scroll, 3);

    let bar = reader.app.areas.bar;
    reader.mouse(MouseEventKind::Down(MouseButton::Left), (bar.x, 5));
    reader.mouse(
        MouseEventKind::Drag(MouseButton::Left),
        (bar.x, bar.bottom()),
    );
    assert_eq!(reader.app.tab().scroll, reader.app.tab().max_scroll());
}

// ─── Finding ─────────────────────────────────────────────────────

#[test]
fn search_runs_as_you_type_and_escape_returns() {
    let mut reader = Reader::body(&long_document(40));
    reader.press("j j j /").type_text("section 30");
    assert_eq!(reader.app.tab().search.matches.len(), 2);
    assert!(reader.app.tab().scroll > 50);
    assert!(reader.screen().contains("1 of 2"));
    reader.press("esc");
    assert_eq!(reader.app.tab().scroll, 3);
    assert_eq!(reader.app.tab().search.query, "");
}

#[test]
fn stepping_through_matches_wraps_around() {
    let mut reader = Reader::body("# One\n\nneedle\n\nhay\n\nneedle\n");
    reader.press("/").type_text("needle").press("enter");
    let first = reader.app.tab().search.current;
    reader.press("n");
    assert_ne!(reader.app.tab().search.current, first);
    reader.press("n");
    assert_eq!(reader.app.tab().search.current, first);
    reader
        .press("/")
        .type_text("nothing like it")
        .press("enter");
    assert_eq!(reader.toast(), "no matches for nothing like it");
}

#[test]
fn the_theme_finder_previews_and_escape_puts_it_back() {
    let mut custom = load_theme_or_default("nord");
    custom.tokens.meta.name = "mine".to_string();
    let mut reader = Reader::body("# Title\n");
    reader.app.set_skin(Skin::new(custom, None));
    let mine = reader.app.skin.key;

    reader.press("t down down");
    assert_ne!(reader.app.skin.key, mine, "moving should preview");
    reader.press("esc");
    assert_eq!(reader.app.skin.key, mine);

    reader.press("t").type_text("dracula").press("enter");
    assert_eq!(reader.app.skin.name.as_deref(), Some("dracula"));
    assert_eq!(reader.app.reader_config().theme.as_deref(), Some("dracula"));
}

#[test]
fn a_theme_that_was_only_tried_on_is_not_kept() {
    let mut reader = Reader::body("text\n");
    let before = reader.app.reader_config();
    reader.press("t");
    reader.app.on_paste("dracula");
    assert_eq!(reader.app.reader_config().theme.as_deref(), Some("dracula"));
    // What happens when the window closes.
    reader.app.dismiss_preview();
    assert_eq!(reader.app.reader_config(), before);

    reader.press("esc t");
    reader.app.on_paste("dracula");
    reader.press("enter");
    reader.app.dismiss_preview();
    assert_eq!(reader.app.reader_config().theme.as_deref(), Some("dracula"));
}

#[test]
fn a_theme_from_a_file_does_not_replace_the_saved_one() {
    let mut settings = settings();
    settings.reader.theme = Some("nord".to_string());
    let mut reader = Reader::with(opened("# Title\n"), settings, None);
    let custom = load_theme_or_default("dracula");
    reader.app.set_skin(Skin::new(custom, None));
    assert_eq!(reader.app.reader_config().theme.as_deref(), Some("nord"));
}

#[test]
fn project_search_opens_the_file_at_the_match() {
    let long = format!("{}needle in here\n", long_document(30));
    let dir = project(&[("a.md", "# A\n"), ("docs/b.md", &long)]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.press("S").type_text("needle in");
    reader.wait_until("the search", |reader| {
        reader
            .app
            .finder
            .as_ref()
            .is_some_and(|f| !f.rows.is_empty())
    });
    reader.press("enter");
    assert_eq!(reader.app.tabs.len(), 2);
    reader.find("needle in here");
    assert_eq!(reader.app.tab().search.matches.len(), 1);
}

#[test]
fn bookmarks_open_files_and_directories() {
    let dir = project(&[("notes/one.md", "# One\n"), ("two.md", "# Two\n")]);
    let mut settings = settings();
    for (name, target) in [("a-notes", "notes"), ("b-two", "two.md")] {
        let path = dir.path().join(target).display().to_string();
        settings.user.bookmarks.insert(name.to_string(), path);
    }
    let mut reader = Reader::with(opened("# Start\n"), settings, None);
    reader.press("B enter");
    assert_eq!(reader.app.side, Some(Side::Files));
    assert!(reader.screen().contains("one.md"));
    reader.press("B down enter");
    assert_eq!(reader.app.tab().title, "Two");
}

#[test]
fn the_command_palette_runs_commands() {
    let mut reader = Reader::body(&long_document(10));
    reader.press(":").type_text("bottom").press("enter");
    assert_eq!(reader.app.tab().scroll, reader.app.tab().max_scroll());
    reader.press("ctrl-k");
    assert_eq!(
        reader.app.finder.as_ref().map(|f| f.kind),
        Some(Kind::Commands)
    );
}

#[test]
fn configured_keys_win_over_defaults() {
    let mut settings = settings();
    settings
        .user
        .keybindings
        .insert("bottom".to_string(), "ctrl-g".to_string());
    settings
        .user
        .keybindings
        .insert("help".to_string(), "q".to_string());
    let mut reader = Reader::with(opened(&long_document(20)), settings, None);
    reader.press("ctrl-g");
    assert_eq!(reader.app.tab().scroll, reader.app.tab().max_scroll());
    reader.press("q");
    assert!(reader.app.help.is_some() && !reader.app.quit);
}

#[test]
fn escape_backs_out_but_never_quits() {
    let mut reader = Reader::body(&long_document(5));
    reader.press("esc esc esc");
    assert!(!reader.app.quit);
    reader.press("q");
    assert!(reader.app.quit);
}

// ─── Links and history ───────────────────────────────────────────

#[test]
fn links_open_in_place_and_history_returns_to_the_same_spot() {
    let long = format!("{}[to b](b.md#deep)\n", long_document(30));
    let deep = format!(
        "# Beta\n\n{}## Deep\n\nhere\n\n{}",
        "x\n\n".repeat(40),
        "y\n\n".repeat(40)
    );
    let dir = project(&[("a.md", &long), ("b.md", &deep)]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.press("G");
    let before = reader.app.tab().scroll;
    let link = reader.find("to b");
    reader.click(link);
    assert_eq!(reader.app.tab().title, "Beta");
    assert_eq!(reader.app.tab().breadcrumbs(), ["Beta", "Deep"]);

    reader.press("b");
    assert_eq!(reader.app.tab().title, "Title");
    assert_eq!(reader.app.tab().scroll, before);
    reader.press("F");
    assert_eq!(reader.app.tab().title, "Beta");
}

#[test]
fn links_follow_by_letter() {
    let mut reader =
        Reader::body("# Top\n\n[one](#first) and [two](#second)\n\n## First\n\n## Second\n");
    reader.press("f");
    let marks = &reader.app.hints.as_ref().expect("hints").marks;
    assert_eq!(marks.len(), 2);
    reader.press("s");
    assert!(reader.app.hints.is_none());
    assert_eq!(reader.app.tab().back.len(), 1);
}

#[test]
fn a_piped_document_can_be_returned_to() {
    let dir = project(&[("b.md", "# Beta\n")]);
    let mut document = opened("# Piped\n\n[to b](b.md)\n");
    document.base_dir = Some(dir.path().to_path_buf());
    let mut reader = Reader::with(document, settings(), None);
    let link = reader.find("to b");
    reader.click(link);
    assert_eq!(reader.app.tab().title, "Beta");
    reader.press("b");
    assert_eq!(reader.app.tab().title, "Piped");
    // The base directory has to come back too, or its links break.
    let link = reader.find("to b");
    reader.click(link);
    assert_eq!(reader.app.tab().title, "Beta");
}

#[test]
fn clicking_below_the_text_follows_nothing() {
    let mut reader = Reader::body("# T\n\n[go](#t)\n");
    let (x, y) = reader.find("go");
    reader.click((x, y + 6));
    assert!(reader.app.tab().back.is_empty());
}

#[test]
fn anchors_unfold_what_hides_them() {
    let body = format!(
        "[go](#inner)\n\n{}### Inner\n\nfound me\n",
        long_document(12)
    );
    let mut reader = Reader::body(&body);
    reader.press("Z");
    assert!(!reader.screen().contains("Body of section 3"));
    let link = reader.find("go");
    reader.click(link);
    reader.find("found me");
}

#[test]
fn only_readable_files_inside_the_project_open_here() {
    let dir = project(&[
        ("docs/a.md", "# A\n"),
        ("docs/b.md", "# B\n"),
        ("out.md", "# Out\n"),
        ("docs/n.bin", "\u{0}\u{1}\u{2}"),
    ]);
    let reader = Reader::file(&dir.path().join("docs/a.md"));
    let (path, jump) = reader.app.local_target("b.md#deep").expect("a sibling");
    assert!(path.ends_with("docs/b.md"));
    assert_eq!(jump, Some(super::tab::Jump::Anchor("deep".to_string())));
    for url in [
        "https://example.com/b.md",
        "n.bin",
        "../out.md",
        "missing.md",
        "/etc/hosts",
    ] {
        assert!(reader.app.local_target(url).is_none(), "{url}");
    }
}

#[test]
fn long_names_and_titles_stay_in_the_column() {
    let long = "several words that go on until they are far wider than the page ".repeat(2);
    let long = long.trim();
    let bodies = [
        format!("![{long}](missing.png)"),
        format!("- ![{long}](missing.png)"),
        format!("<p align=\"center\"><img src=\"missing.png\" alt=\"{long}\"></p>"),
        format!("> ![{long}](missing.png)"),
        format!("> [!NOTE] {long}\n> x"),
        format!("```{}\nx\n```", long.replace(' ', "-")),
    ];
    for blank in ["&nbsp;", "\u{a0}", "&#8195;"] {
        Reader::body(&format!("> [!NOTE] {blank}\n> below")).find("below");
        Reader::body(&format!("![{blank}](missing.png)\n\nbelow")).find("below");
    }
    for body in &bodies {
        for width in [44, 70] {
            let reader = Reader::body(body).resize(width, 40);
            let edge = usize::from(reader.app.areas.page.width) - 2;
            for line in &reader.app.tab().layout.lines {
                assert!(line.width() <= edge, "{body} at {width}: {}", line.width());
            }
            let lines = reader.app.tab().layout.lines.iter();
            let text: Vec<String> = lines.map(Line::plain).collect();
            let said = text.concat().matches("page").count();
            assert!(said == 2 || body.starts_with("```"), "{body}: {text:?}");
        }
    }
}

/// A browser would open in front of nobody, and saying that it did is worse.
#[test]
fn links_are_copied_where_no_browser_would_be_seen() {
    thread_local!(static COPIED: RefCell<String> = const { RefCell::new(String::new()) });
    let mut reader = Reader::body("[site](<https://example.com/a&#10;rm b>)\n");
    reader.app.shows_windows = false;
    reader.app.clipboard = |text| {
        COPIED.set(text.to_string());
        Ok(())
    };
    let link = reader.find("site");
    reader.click(link);
    let copied = COPIED.take();
    assert!(copied.starts_with("https://example.com/a"), "{copied:?}");
    assert!(!copied.contains('\n'), "{copied:?}");
    assert!(reader.screen().contains("copied the link"));
}

#[test]
fn remote_documents_only_follow_links_on_their_own_host() {
    let url = url::Url::parse("https://raw.example.com/o/r/HEAD/README.md").expect("url");
    let mut document = opened("# Remote\n");
    document.origin = Some(DocumentOrigin::Remote(url));
    let reader = Reader::with(document, settings(), None);
    let (target, _) = reader.app.remote_target("docs/a.md#x").expect("same host");
    assert_eq!(
        target.as_str(),
        "https://raw.example.com/o/r/HEAD/docs/a.md"
    );
    for url in [
        "https://evil.example.net/a.md",
        "release.zip",
        "http://raw.example.com/a.md",
    ] {
        assert!(reader.app.remote_target(url).is_none(), "{url}");
    }
}

#[test]
fn hovering_shows_where_a_link_goes_without_following_it() {
    let mut reader = Reader::body("# Title\n\n[site](https://example.com/page)\n");
    let link = reader.find("site");
    reader.mouse(MouseEventKind::Moved, link);
    assert!(reader.screen().contains("https://example.com/page"));
    reader.mouse(MouseEventKind::Moved, (link.0, link.1 + 5));
    assert!(!reader.screen().contains("https://example.com/page"));
}

#[test]
fn hovering_a_footnote_shows_its_text() {
    let body = format!(
        "Claim[^a].\n\n{}[^a]: the small print\n",
        "x\n\n".repeat(60)
    );
    let mut reader = Reader::body(&body);
    let (x, y) = reader.find("Claim");
    assert!(!reader.screen().contains("the small print"));
    reader.mouse(MouseEventKind::Moved, (x + 5, y));
    assert!(reader.screen().contains("the small print"));
}

// ─── Selecting and copying ───────────────────────────────────────

#[test]
fn dragging_selects_text_and_clicks_select_words() {
    let mut reader = Reader::body("alpha beta gamma\n");
    let (x, y) = reader.find("alpha");
    let plain = reader.colors((x, y));
    reader.mouse(MouseEventKind::Down(MouseButton::Left), (x, y));
    reader.mouse(MouseEventKind::Drag(MouseButton::Left), (x + 9, y));
    assert_ne!(reader.colors((x, y)), plain, "the selection should show");
    let text = |reader: &Reader| {
        let lines = &reader.app.tab().layout.lines;
        reader.app.selection.expect("selection").text(lines)
    };
    assert_eq!(text(&reader), "alpha beta");

    let mut reader = Reader::body("alpha beta gamma\n");
    reader.mouse(MouseEventKind::Down(MouseButton::Left), (x + 7, y));
    reader.mouse(MouseEventKind::Down(MouseButton::Left), (x + 7, y));
    assert_eq!(text(&reader), "beta");
}

#[test]
fn the_only_code_block_on_screen_copies_without_asking() {
    let mut reader = Reader::body("# T\n\n```rust\nfn main() {}\n```\n");
    reader.press("c");
    assert_eq!(reader.toast(), "copied 1 line of code");
    reader = Reader::body("```\na\n```\n\ntext\n\n```\nb\n```\n");
    reader.press("c");
    assert_eq!(reader.app.hints.as_ref().map(|h| h.marks.len()), Some(2));
}

// ─── Folding and source ──────────────────────────────────────────

#[test]
fn details_open_with_the_keyboard_and_the_mouse() {
    let body = "<details><summary>More</summary><p>Hidden body</p></details>\n";
    let mut reader = Reader::body(body);
    assert!(!reader.screen().contains("Hidden body"));
    reader.press("z");
    assert!(reader.screen().contains("Hidden body"));
    let summary = reader.find("More");
    reader.click(summary);
    assert!(!reader.screen().contains("Hidden body"));
}

#[test]
fn folding_a_section_hides_only_that_section() {
    let mut reader = Reader::body(&long_document(3));
    // Even on a page too short to scroll, the keys know where they are.
    reader.press("] ] ] ] z");
    let screen = reader.screen();
    assert!(!screen.contains("Body of section 1"), "{screen}");
    assert!(screen.contains("Body of section 2"));
    reader.press("z");
    assert!(reader.screen().contains("Body of section 1"));
}

#[test]
fn source_view_keeps_your_place_both_ways() {
    let mut reader = Reader::body(&long_document(40));
    reader.press("] ] ] ] ] ] ] ]");
    let section = reader.app.tab().breadcrumbs().join("/");
    reader.press("r");
    assert_eq!(reader.app.tab().view, View::Source);
    let top = reader.find("## Section 3");
    assert_eq!(top.1, reader.app.areas.page.y);
    reader.press("r");
    assert_eq!(reader.app.tab().breadcrumbs().join("/"), section);
}

// ─── Tabs, files, and sessions ───────────────────────────────────

#[test]
fn tabs_switch_close_and_stay_unique() {
    let dir = project(&[("a.md", "# A\n"), ("b.md", "# B\n")]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.app.open_file(&dir.path().join("b.md"), None);
    reader.app.open_file(&dir.path().join("a.md"), None);
    assert_eq!((reader.app.tabs.len(), reader.app.active), (2, 0));
    reader.draw();
    reader.press("L");
    assert_eq!(reader.app.tab().title, "B");
    reader.press("x");
    assert_eq!(reader.app.tab().title, "A");
    reader.press("x");
    assert_eq!(reader.app.tabs.len(), 1, "the last tab stays");
}

#[cfg(unix)]
#[test]
fn the_file_sidebar_starts_at_the_open_file_behind_a_symlink() {
    let dir = project(&[("real/a.md", "# A\n"), ("real/b.md", "# B\n")]);
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path().join("real"), &link).expect("symlink");
    let mut reader = Reader::file(&link.join("b.md"));
    reader.press("e");
    let files = &reader.app.files;
    assert_eq!(files.entries[files.selected].name, "b.md");
}

#[test]
fn the_file_sidebar_walks_directories_and_opens_files() {
    let dir = project(&[("a.md", "# A\n"), ("docs/deep.md", "# Deep\n")]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.press("e");
    assert!(reader.screen().contains("docs/"));
    reader.press("k enter");
    assert!(reader.screen().contains("deep.md"));
    reader.press("j enter");
    assert_eq!(reader.app.tab().title, "Deep");
}

#[test]
fn csv_files_open_as_tables_everywhere() {
    let dir = project(&[
        ("a.md", "[data](d.csv)\n"),
        ("d.csv", "name,count\nalpha,1\n"),
    ]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    let link = reader.find("data");
    reader.click(link);
    assert_eq!(reader.app.tab().layout.codes.len(), 0);
    reader.find("alpha");

    std::fs::write(dir.path().join("d.csv"), "name,count\nbeta,2\n").expect("write");
    reader.app.reload(0);
    reader.draw();
    assert_eq!(reader.app.tab().layout.codes.len(), 0);
    reader.find("beta");
}

#[test]
fn asking_for_a_file_gives_exactly_that_file_where_you_left_it() {
    let dir = project(&[("a.md", &long_document(40)), ("b.md", "# B\n")]);
    let (a, b) = (dir.path().join("a.md"), dir.path().join("b.md"));
    let session = ReaderSession {
        tabs: vec![b.clone()],
        positions: vec![SavedPosition {
            path: a.clone(),
            position: Position {
                block: 21,
                offset: 0,
            },
        }],
    };
    let mut reader = Reader::file(&a);
    reader.app.restore_session(session.clone(), None);
    reader.app.tab_mut().invalidate();
    reader.draw();
    assert_eq!(reader.app.tabs.len(), 1);
    assert_eq!(reader.app.tab().position().block, 21);

    // On a directory, its tabs come back behind the landing document.
    let mut reader = Reader::file(&a);
    reader.app.restore_session(session, Some(dir.path()));
    assert_eq!((reader.app.tabs.len(), reader.app.active), (2, 0));
}

#[test]
fn saving_a_session_keeps_what_other_readers_saved() {
    let dir = project(&[("a.md", &long_document(40))]);
    let a = dir.path().join("a.md");
    let saved = |path: &str, block| SavedPosition {
        path: path.into(),
        position: Position { block, offset: 0 },
    };
    let mut reader = Reader::file(&a);
    reader.press("G");
    let end = reader.app.tab().position();
    reader.app.remember_position(0);
    let on_disk = ReaderSession {
        tabs: vec!["/other.md".into()],
        positions: vec![saved("/other.md", 3), saved(a.to_str().expect("utf-8"), 1)],
    };
    let session = reader.app.session(on_disk.clone());
    assert_eq!(session.tabs, on_disk.tabs, "one file is not a set of tabs");
    reader.app.browsing = true;
    let session = reader.app.session(on_disk);
    assert_eq!(session.tabs, std::slice::from_ref(&a));
    assert_eq!(
        session.positions,
        [
            SavedPosition {
                path: a,
                position: end
            },
            saved("/other.md", 3)
        ]
    );
}

#[test]
fn every_tab_keeps_its_place() {
    let dir = project(&[("a.md", &long_document(40)), ("b.md", &long_document(40))]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.app.open_file(&dir.path().join("b.md"), None);
    reader.press("H G");
    let end = reader.app.tab().position();
    reader.press("L ] ]");
    let session = reader.app.session(ReaderSession::default());
    let a = session
        .positions
        .iter()
        .find(|saved| saved.path.ends_with("a.md"));
    assert_eq!(a.map(|saved| saved.position), Some(end));
}

#[test]
fn a_directory_lands_on_its_readme_or_the_file_finder() {
    let dir = project(&[("Readme.md", "# Hi\n"), ("empty/x.md", "# X\n")]);
    let landing = docs::landing_document(dir.path()).expect("readme");
    assert!(landing.ends_with("Readme.md"));
    let bare = dir.path().join("empty");
    assert_eq!(docs::landing_document(&bare), None);
    let mut reader = Reader::body("");
    reader.app.start_browsing(&bare);
    reader.wait_until("the file list", |reader| {
        reader
            .app
            .finder
            .as_ref()
            .is_some_and(|f| f.rows.len() == 1)
    });
    assert_eq!(reader.app.tab().title, "empty/");
    reader.press("enter");
    assert_eq!(reader.app.tab().title, "X");
}

// ─── Content that changes ────────────────────────────────────────

#[test]
fn saving_the_file_reloads_it_in_place_and_marks_what_changed() {
    let dir = project(&[("a.md", &long_document(40))]);
    let path = dir.path().join("a.md");
    let mut reader = Reader::file(&path);
    reader.press("] ] ] ] ] ]");
    let section = reader.app.tab().breadcrumbs().join("/");
    let body = long_document(40).replace("Body of section 2.", "Rewritten.");
    std::fs::write(&path, body).expect("write");
    reader.wait_until("the reload", |reader| {
        reader.app.tab().source.contains("Rewritten")
    });
    assert_eq!(reader.app.tab().breadcrumbs().join("/"), section);
    assert_eq!(reader.app.tab().changed.len(), 1);
    let (x, y) = reader.find("Rewritten");
    let bar = &reader.terminal.backend().buffer()[(x - 2, y)];
    assert_eq!(bar.symbol(), reader.app.glyphs.quote_bar());
    reader.press("esc");
    assert!(reader.app.tab().changed.is_empty());
}

#[test]
fn a_file_that_is_empty_for_a_moment_keeps_the_place() {
    let dir = project(&[("a.md", &long_document(40))]);
    let path = dir.path().join("a.md");
    let mut reader = Reader::file(&path);
    reader.press("] ] ] ] ] ]");
    let section = reader.app.tab().breadcrumbs().join("/");
    std::fs::write(&path, "").expect("write");
    reader.wait_until("the change", |reader| reader.app.tab().emptied.is_some());
    assert!(reader.app.tab().source.contains("Section 9"));
    std::fs::write(&path, long_document(41)).expect("write");
    reader.wait_until("the reload", |reader| {
        reader.app.tab().source.contains("Section 40")
    });
    assert_eq!(reader.app.tab().breadcrumbs().join("/"), section);
    // It really was emptied.
    std::fs::write(&path, "").expect("write");
    reader.wait_until("the empty file", |reader| {
        reader.app.tab().source.is_empty()
    });
}

#[test]
fn piped_text_streams_in_and_follows_the_end() {
    let (tx, chunks) = channel();
    let mut reader = Reader::body("");
    reader.app.stream = Some(Stream::of(chunks));
    // Split inside a multi-byte character, as a pipe would.
    let text = format!("# Log\n\n{}caf\u{e9} done\n", "line\n\n".repeat(60));
    let (head, tail) = text.as_bytes().split_at(text.len() - 7);
    tx.send(head.to_vec()).expect("send");
    reader.draw();
    let first = reader.app.tab().max_scroll();
    assert_eq!(reader.app.tab().scroll, 0, "start reading at the top");
    reader.press("G");
    tx.send(tail.to_vec()).expect("send");
    tx.send(b"\n\nand more\n\nand more\n".to_vec())
        .expect("send");
    drop(tx);
    reader.draw();
    assert!(reader.app.tab().max_scroll() > first);
    reader.find("caf\u{e9} done");
    assert_eq!(reader.app.tab().scroll, reader.app.tab().max_scroll());
    assert!(!reader.app.is_streaming());
}

// ─── Figures ─────────────────────────────────────────────────────

fn png(path: &Path, width: u32, height: u32) {
    image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 90]))
        .save(path)
        .expect("png");
}

#[test]
fn images_are_drawn_wherever_they_appear() {
    let dir = project(&[]);
    png(&dir.path().join("a.png"), 100, 100);
    let mut document = opened("Before\n\n- item\n\n  ![pic](a.png)\n\nAfter\n");
    document.base_dir = Some(dir.path().to_path_buf());
    let mut reader = Reader::with(document, settings(), Some(Picker::halfblocks()));
    reader.wait_until("the image", |reader| !reader.app.figures.busy());
    reader.draw();
    let figures = &reader.app.tab().layout.figures;
    assert_eq!(figures.len(), 1);
    let red = Color::Rgb(200, 40, 90);
    let cells = &reader.terminal.backend().buffer().content;
    assert!(cells.iter().any(|cell| cell.fg == red || cell.bg == red));
}

#[test]
fn a_picture_that_is_a_link_can_be_followed() {
    let dir = project(&[]);
    png(&dir.path().join("a.png"), 100, 100);
    for body in [
        "# T\n\n[![pic](a.png)](#there)\n\n## There\n",
        "# T\n\n<a href=\"#there\"><img src=\"a.png\" alt=\"pic\"></a>\n\n## There\n",
    ] {
        for picker in [Some(Picker::halfblocks()), None] {
            let drawn = picker.is_some();
            let mut document = opened(body);
            document.base_dir = Some(dir.path().to_path_buf());
            let mut reader = Reader::with(document, settings(), picker);
            reader.wait_until("the image", |reader| !reader.app.figures.busy());
            reader.draw();
            assert_eq!(reader.app.tab().layout.figures.len(), usize::from(drawn));
            reader.press("f");
            let marks = &reader.app.hints.as_ref().expect("hints").marks;
            assert_eq!(marks.len(), 1);
            let at = marks[0].at;
            reader.press("Esc");
            let page = reader.app.areas.page;
            let col = page.x + u16::try_from(at.col).expect("small");
            let row = page.y + u16::try_from(at.line).expect("small");
            reader.click((col + 1, row));
            assert_eq!(reader.app.tab().back.len(), 1, "{body}");
        }
    }
}

#[test]
fn a_missing_image_falls_back_to_its_description() {
    let mut document = opened("![a lovely chart](nope.png)\n");
    document.base_dir = Some(std::env::temp_dir());
    let mut reader = Reader::with(document, settings(), Some(Picker::halfblocks()));
    reader.wait_until("the load to fail", |reader| !reader.app.figures.busy());
    reader.find("a lovely chart");
}

#[test]
fn display_math_becomes_a_figure() {
    let body = "# T\n\n```math\nE = m c^2\n```\n";
    let mut reader = Reader::with(opened(body), settings(), Some(Picker::halfblocks()));
    reader.wait_until("the equation", |reader| {
        reader
            .app
            .tab()
            .layout
            .figures
            .iter()
            .any(|figure| matches!(figure.source, FigureSource::Math(_)))
    });
}

#[test]
fn highlighted_text_keeps_its_theme_colors() {
    let reader = Reader::body("==marked== text\n");
    let at = reader.find("marked");
    let Rgb(r, g, b) = reader.app.skin.palette.highlight_bg;
    assert_eq!(reader.colors(at).1, Color::Rgb(r, g, b));
}

// ─── Code colors ─────────────────────────────────────────────────

/// Foreground colors in use on the row that contains `text`.
fn colors_on(reader: &Reader, text: &str) -> HashSet<Color> {
    let page = reader.app.areas.page;
    let buffer = reader.terminal.backend().buffer();
    let (_, row) = reader.find(text);
    (page.left()..page.right())
        .map(|x| &buffer[(x, row)])
        .filter(|cell| !cell.symbol().trim().is_empty())
        .map(|cell| cell.fg)
        .collect()
}

#[test]
fn code_gets_its_colors_without_moving_anything() {
    let code = "```rust\nfn main() { let a = \"b\"; }\n```\n";
    let mut reader = Reader::body(&format!("# T\n\n{code}\n> {code}\n\nend\n"));
    let lines = reader.app.tab().layout.lines.len();
    reader.wait_until("colors", |reader| !reader.app.colorist.busy());
    assert!(colors_on(&reader, "fn main").len() > 2);
    assert_eq!(reader.app.tab().layout.lines.len(), lines);
    assert!(reader.app.tab().uncolored().is_empty());
}

#[test]
fn code_being_written_keeps_the_colors_it_has() {
    let mut reader = Reader::body("```rust\nfn main() {\n```\n");
    reader.wait_until("colors", |reader| !reader.app.colorist.busy());
    let before = colors_on(&reader, "fn main");
    assert!(before.len() > 1);
    reader
        .app
        .tab_mut()
        .update("```rust\nfn main() {\n    let a = 1;\n```\n".to_string());
    // No waiting for the highlighter here.
    let tab = reader.app.tab_mut();
    assert_eq!(tab.uncolored().len(), 1);
    let blocks = tab.doc.code_blocks_mut();
    assert!(blocks[0].1[0].len() > 1, "first line lost its colors");
    assert_eq!(blocks[0].1[1].len(), 1, "second line has none yet");
}

#[test]
fn contents_open_over_a_narrow_page_and_leave_when_done() {
    let mut reader = Reader::body("# One\n\ntext\n\n## Two\n\nmore\n").resize(50, 12);
    assert_eq!(reader.app.areas.side, None);
    reader.press("o");
    assert!(reader.app.areas.side.is_some());
    reader.press("j enter");
    assert_eq!(reader.app.areas.side, None);
    reader.press("o o");
    assert_eq!(reader.app.areas.side, None);
}

// ─── Titles ──────────────────────────────────────────────────────

/// A terminal with real graphics, ten by twenty pixel cells.
fn kitty() -> Picker {
    let mut picker = Picker::halfblocks();
    picker.set_protocol_type(ProtocolType::Kitty);
    picker
}

#[test]
fn titles_reserve_their_rows_and_keep_their_text() {
    let body = "# Big title\n\nprose\n\n### Small\n\nmore\n";
    let mut reader = Reader::with(opened(body), settings(), Some(kitty()));
    let layout = &reader.app.tab().layout;
    assert_eq!(layout.figures.len(), 1);
    // Two rows of title and the rule under it.
    assert_eq!(layout.blocks[0].len(), 3);
    let before = layout.lines.len();
    reader.wait_until("the title", |reader| !reader.app.figures.busy());
    assert_eq!(reader.app.tab().layout.lines.len(), before);
    assert!(!reader.screen_page().contains("Big title"));

    // Found text has to be visible as text.
    reader.press("/").type_text("title").press("enter");
    assert!(reader.screen_page().contains("Big title"));
}

#[test]
fn a_diagram_that_cannot_be_drawn_says_why() {
    let body = "```mermaid\nflowchart LR\n  A -->\n```\n";
    let mut reader = Reader::with(opened(body), settings(), Some(kitty()));
    reader.wait_until("the reason", |reader| {
        reader
            .screen()
            .contains("can't draw this: invalid flowchart")
    });
    assert!(reader.screen().contains("A -->"), "the source stays");
}

#[test]
fn a_page_keeps_still_while_its_colors_change() {
    let body = format!(
        "```mermaid\nflowchart LR\n  A --> B\n```\n\n$$x^2$$\n\n{}",
        long_document(30)
    );
    let mut reader = Reader::with(opened(&body), settings(), Some(kitty()));
    reader.wait_until("the figures", |reader| {
        !reader.app.figures.busy() && reader.app.tab().layout.figures.len() > 1
    });
    let lines = reader.app.tab().layout.lines.len();
    let figures = reader.app.tab().layout.figures.len();
    reader.app.page_patience = Duration::from_secs(20);
    reader.press("t");
    for _ in 0..5 {
        reader.press("down");
        assert!(reader.screen_page().contains('\u{10eeee}'), "never without");
        assert_eq!(reader.app.tab().layout.figures.len(), figures);
        assert_eq!(reader.app.tab().layout.lines.len(), lines);
    }
    reader.wait_until("new figures", |reader| !reader.app.figures.busy());
    assert_eq!(reader.app.tab().layout.lines.len(), lines);
}

#[test]
fn titles_with_links_or_on_a_tinted_background_stay_text() {
    let body = "# See [docs](https://example.com)\n\n> [!NOTE]\n> # Inside\n";
    let reader = Reader::with(opened(body), settings(), Some(kitty()));
    assert_eq!(reader.app.tab().layout.figures.len(), 0);
}

#[test]
fn emoji_never_print_their_hidden_cell() {
    let body = "a\n\nb\n\nlove \u{2764}\u{fe0f} x\n";
    let mut reader = Reader::body(body).resize(60, 5);
    let before = reader.terminal.backend().buffer().clone();
    reader.press("j");
    reader.press("j");
    let after = reader.terminal.backend().buffer().clone();
    let heart = |buffer: &Buffer| {
        let at = |idx: &usize| buffer.content[*idx].symbol().contains('\u{fe0f}');
        (0..buffer.content.len()).find(at)
    };
    assert_ne!(heart(&before), heart(&after), "the page should have moved");
    let tail = heart(&after).expect("a heart") + 1;
    let app = &mut reader.app;
    let mut drawn = CellDiffOption::None;
    reader
        .terminal
        .draw(|frame| {
            app.draw(frame);
            drawn = frame.buffer_mut().content[tail].diff_option;
        })
        .expect("draw");
    assert_eq!(drawn, CellDiffOption::Skip);
}

const FOLDED: &str = "[jump](#inner)\n\n<details>\n<summary>More</summary>\n\nhidden **text**\n\n### Inner\n\n</details>\n\nafter\n";

#[test]
fn a_fold_around_markdown_opens_and_closes() {
    let mut reader = Reader::body(FOLDED);
    assert!(!reader.screen().contains("hidden text"));
    reader.find("after");
    let summary = reader.find("More");
    reader.click(summary);
    reader.find("hidden text");
    reader.press("z");
    assert!(!reader.screen().contains("hidden text"));
}

#[test]
fn a_link_into_a_fold_opens_it() {
    let mut reader = Reader::body(FOLDED);
    let link = reader.find("jump");
    reader.click(link);
    reader.find("hidden text");
}

#[test]
fn piped_text_stays_in_its_own_document() {
    let dir = project(&[("b.md", "# Beta\n\nbeta body\n")]);
    let (tx, chunks) = channel();
    let mut document = opened("");
    document.base_dir = Some(dir.path().to_path_buf());
    let mut reader = Reader::with(document, settings(), None);
    reader.app.stream = Some(Stream::of(chunks));
    tx.send(b"# Log\n\n[to b](b.md)\n\n".to_vec())
        .expect("send");
    reader.draw();
    let link = reader.find("to b");
    reader.click(link);
    tx.send(b"another line\n\n".to_vec()).expect("send");
    reader.draw();
    reader.find("beta body");
    assert!(!reader.screen().contains("another line"));

    // It kept arriving in the meantime, and the end of it came too.
    tx.send(b"the last line\n".to_vec()).expect("send");
    drop(tx);
    reader.draw();
    reader.press("b");
    assert_eq!(reader.app.tab().title, "Log");
    reader.find("another line");
    reader.find("the last line");
}

#[test]
fn piped_text_ends_with_its_tab() {
    let dir = project(&[("b.md", "# Beta\n\nbeta body\n")]);
    let (tx, chunks) = channel();
    let mut reader = Reader::body("");
    reader.app.stream = Some(Stream::of(chunks));
    tx.send(b"# Log\n\n".to_vec()).expect("send");
    reader.draw();
    reader.app.open_file(&dir.path().join("b.md"), None);
    reader.press("H x");
    assert_eq!(reader.app.tabs.len(), 1);
    tx.send(b"another line\n".to_vec()).expect("send");
    reader.draw();
    reader.find("beta body");
}

#[test]
fn a_pipe_that_never_ends_is_cut_off() {
    let (tx, chunks) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
    let writer = std::thread::spawn(move || {
        let line = "a line of a log that goes on and on\n\n".repeat(20_000);
        while tx.send(line.clone().into_bytes()).is_ok() {}
    });
    let mut reader = Reader::body("");
    reader.app.stream = Some(Stream::of(chunks));
    while reader.app.is_streaming() {
        // Without drawing: laying out all of this is slow in a debug build.
        reader.app.take_stream(Instant::now());
        std::thread::yield_now();
    }
    writer.join().expect("the writer stops");
    assert_eq!(reader.toast(), "this goes on, showing the first 16 MB");
    assert!(reader.app.tab().source.len() < 18 * 1024 * 1024);
}

fn fetched(body: &str, url: &str) -> Opened {
    Opened {
        origin: Some(DocumentOrigin::Remote(url::Url::parse(url).expect("url"))),
        ..opened(body)
    }
}

#[test]
fn a_fetched_page_lands_in_the_tab_that_asked_for_it() {
    let dir = project(&[("b.md", "# Beta\n")]);
    let site = "https://example.com/README.md";
    let mut reader = Reader::with(fetched("# Remote\n", site), settings(), None);
    let (tx, fetch) = docs::Fetch::pending(docs::Arrival::Follow(None));
    reader.app.tab_mut().fetch = Some(fetch);
    reader.app.open_file(&dir.path().join("b.md"), None);
    tx.send(Ok(fetched("# Next\n", "https://example.com/next.md")))
        .expect("send");
    reader.draw();
    assert_eq!(reader.app.tab().title, "Beta");
    reader.press("H");
    assert_eq!(reader.app.tab().title, "Next");
    assert_eq!(reader.app.tab().back.len(), 1);

    // Back goes nowhere until the page is here, however often it's pressed.
    let (tx, fetch) = docs::Fetch::pending(docs::Arrival::Travel(true));
    reader.app.tab_mut().fetch = Some(fetch);
    assert_eq!(reader.app.tab().back.len(), 1);
    tx.send(Ok(fetched("# Remote\n", site))).expect("send");
    reader.draw();
    let tab = reader.app.tab();
    assert_eq!((tab.title.as_str(), tab.back.len()), ("Remote", 0));
    assert_eq!(tab.forward.len(), 1);
}

#[test]
fn going_somewhere_else_forgets_the_page_being_fetched() {
    let mut reader = Reader::body("# Top\n\n[down](#end)\n\n## End\n");
    let (tx, fetch) = docs::Fetch::pending(docs::Arrival::Follow(None));
    reader.app.tab_mut().fetch = Some(fetch);
    let link = reader.find("down");
    reader.click(link);
    assert!(tx.send(Ok(opened("# Late\n"))).is_err());
    reader.draw();
    assert_eq!(reader.app.tab().title, "Top");
}

#[test]
fn a_missing_file_does_not_use_up_the_history() {
    let dir = project(&[("a.md", "# A\n\n[to b](b.md)\n"), ("b.md", "# B\n")]);
    let a = dir.path().join("a.md");
    let mut reader = Reader::file(&a);
    let link = reader.find("to b");
    reader.click(link);
    std::fs::rename(&a, dir.path().join("away.md")).expect("rename");
    reader.press("b");
    assert_eq!(reader.app.tab().title, "B");
    assert!(reader.app.tab().forward.is_empty());
    std::fs::rename(dir.path().join("away.md"), &a).expect("rename");
    reader.press("b");
    assert_eq!(reader.app.tab().title, "A");
}

#[test]
fn a_reload_takes_letters_off_links_that_moved() {
    let dir = project(&[
        ("a.md", "# A\n\n[one](one.md)\n"),
        ("one.md", "# One\n"),
        ("zero.md", "# Zero\n"),
    ]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.press("f");
    std::fs::write(
        dir.path().join("a.md"),
        "# A\n\n[zero](zero.md) [one](one.md)\n",
    )
    .expect("write");
    reader.app.reload(0);
    reader.draw();
    assert!(reader.app.hints.is_none());
}

#[test]
fn folds_follow_their_heading_through_an_edit() {
    let before = "# T\n\n## One\n\nfirst\n\n## Two\n\nsecond\n";
    let dir = project(&[("a.md", before)]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.press("] ] z");
    assert!(!reader.screen_page().contains("first"));
    let after = before.replace("# T\n", "# T\n\nnew\n\nand more\n");
    std::fs::write(dir.path().join("a.md"), after).expect("write");
    reader.app.reload(0);
    reader.draw();
    let page = reader.screen_page();
    assert!(!page.contains("first") && page.contains("second"), "{page}");
}

#[test]
fn an_open_fold_stays_open_while_its_content_changes() {
    let before = "# T\n\n<details><summary>More</summary>\n\nfirst\n\n</details>\n";
    let dir = project(&[("a.md", before)]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    assert!(!reader.screen_page().contains("first"));
    let fold = reader.find("More");
    reader.click(fold);
    assert!(reader.screen_page().contains("first"));
    std::fs::write(dir.path().join("a.md"), before.replace("first", "changed")).expect("write");
    reader.app.reload(0);
    reader.draw();
    assert!(reader.screen_page().contains("changed"));
}

#[test]
fn looking_at_the_files_leaves_the_contents_setting_alone() {
    let mut reader = Reader::body(&long_document(4));
    assert_eq!(reader.app.reader_config().outline, Some(true));
    reader.press("e");
    assert_eq!(reader.app.reader_config().outline, Some(true));
    reader.press("e");
    assert_eq!(reader.app.side, Some(Side::Contents));
    reader.press("o");
    assert_eq!(reader.app.reader_config().outline, Some(false));
}

#[test]
fn changing_tabs_ends_a_search() {
    let dir = project(&[("a.md", &long_document(4)), ("b.md", &long_document(4))]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    reader.app.open_file(&dir.path().join("b.md"), None);
    reader.press("/").type_text("section");
    let (tab, _) = reader.app.areas.tabs[0];
    reader.click((tab.x + 2, tab.y));
    assert_eq!(reader.app.active, 0);
    assert!(reader.app.searching.is_none());
}

/// The first and last cell of every line that isn't blank.
fn edges(markdown: &str) -> Vec<(usize, usize)> {
    let reader = Reader::body(markdown).resize(200, 60);
    let lines = &reader.app.tab().layout.lines;
    let edges = lines.iter().map(super::super::lines::Line::plain);
    edges
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            (
                line.len() - line.trim_start().len(),
                line.trim_end().chars().count(),
            )
        })
        .collect()
}

#[test]
fn tables_have_the_edges_of_the_text() {
    let prose = "words that go on until they reach the edge ".repeat(8);
    let text = edges(&format!("{prose}\n"));
    let left = text[0].0;
    let rule_of = |table: &str| {
        let lines = edges(&format!("{prose}\n\n{table}\n"));
        *lines.last().expect("a rule")
    };
    let short = rule_of("| a | b |\n|---|---|\n| 1 | 2 |");
    let long = rule_of(&format!("| a | b |\n|---|---|\n| 1 | {prose} |"));
    let address = rule_of(&format!(
        "| a |\n|---|\n| https://x.io/{} |",
        "path/".repeat(40)
    ));
    assert_eq!(short, long);
    assert_eq!(short, address);
    assert_eq!(short.0, left);

    let columns = "| somewhat-long-word ".repeat(9);
    let wide = rule_of(&format!("{columns}|\n{}|\n{columns}|", "|---".repeat(9)));
    assert!(wide.0 < left && wide.1 > short.1, "{wide:?}");
}

#[test]
fn a_long_name_in_a_table_stays_in_one_piece() {
    let prose = "words that go on until they reach the edge ".repeat(8);
    let name = "SOME_RATHER_LONG_VARIABLE_NAME";
    let table = format!("| a | b | c |\n|---|---|---|\n| {name} | {prose} | {prose} |\n");
    let reader = Reader::body(&format!("{prose}\n\n{table}")).resize(200, 60);
    let lines = &reader.app.tab().layout.lines;
    assert!(lines.iter().any(|line| line.plain().contains(name)));
}
