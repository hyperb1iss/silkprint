//! PDFs, and Markdown as it would be printed.

use pretty_assertions::assert_eq;

use super::*;
use crate::render::pages::PagedDocument;
use crate::render::pages::fixtures::{Builder, locked, show, show_lines};
use crate::render::terminal::model::LinkTarget;
use crate::render::terminal::tui::tab::{Jump, Position};

const LETTER: &str = "0 0 612 792";

/// Six pages in a table of contents of two. The first page has a link to the
/// lower half of the third; `needle` is on the fourth and the last.
fn report() -> Vec<u8> {
    let mut builder = Builder::new();
    let ordinals = ["first", "second", "third", "fourth", "fifth", "sixth"];
    let mut pages: Vec<usize> = ordinals[1..]
        .iter()
        .map(|ordinal| {
            let needle = if matches!(*ordinal, "fourth" | "sixth") {
                "needle"
            } else {
                "hay"
            };
            let lines = [
                format!("This is the {ordinal} page of the report, which"),
                format!("has a {needle} in it."),
            ];
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            let note = show(72.0, 300.0, 10.0, &format!("A note on the {ordinal} page."));
            builder.page(&(show_lines(72.0, 700.0, &lines) + &note), LETTER, "")
        })
        .collect();
    let third = pages[1];
    let link = format!(
        "/Annots [<< /Subtype /Link /Rect [72 598 172 610] /Dest [{third} 0 R /XYZ 72 312 0] >>]"
    );
    let text = show_lines(72.0, 700.0, &["This is the first page of the report."])
        + &show(72.0, 600.0, 10.0, "See the note.");
    pages.insert(0, builder.page(&text, LETTER, &link));
    let root = builder.add(Vec::new());
    builder.add(format!(
        "<< /Title (Beginning) /Dest [{} 0 R /Fit] /Next {} 0 R >>",
        pages[0],
        root + 2
    ));
    builder.add(format!("<< /Title (Middle) /Dest [{third} 0 R /Fit] >>"));
    builder.finish(&pages, &format!("/Outlines << /First {} 0 R >>", root + 1))
}

fn opened_pdf(bytes: Vec<u8>) -> Opened {
    Opened {
        document: Document::Pages(PagedDocument::open(bytes, None).expect("a PDF")),
        ..opened("")
    }
}

/// Pages 60 cells wide, so 600 pixels for 612 points.
fn narrow() -> ReaderSettings {
    let mut settings = settings();
    settings.reader.measure = Some(60);
    settings.reader.outline = Some(false);
    settings
}

fn reader(bytes: Vec<u8>) -> Reader {
    Reader::with(opened_pdf(bytes), narrow(), Some(kitty()))
}

impl Reader {
    fn page(&self) -> Option<usize> {
        self.app.tab().current_page()
    }

    /// The cell where a point on a page is on screen.
    fn cell(&self, page: usize, x: f32, y: f32) -> (u16, u16) {
        let tab = self.app.tab();
        let sheets = tab.sheets.as_ref().expect("pages");
        let line = sheets.line_at(page, y).expect("a page");
        let placed = sheets.placed(page).expect("a page");
        let col = f32::from(u16::try_from(placed.left).expect("small")) + x * placed.scale / 10.0;
        let col = (0..100_u16).rev().find(|c| f32::from(*c) <= col);
        let area = self.app.areas.page;
        (
            area.x + col.expect("on screen"),
            area.y + u16::try_from(line - tab.scroll).expect("on screen"),
        )
    }

    fn marked(&self) -> String {
        let sheets = self.app.tab().sheets.as_ref().expect("pages");
        sheets.marked_text()
    }

    fn settle(&mut self) {
        self.wait_until("the pages", |reader| {
            let tab = reader.app.tab();
            !reader.app.figures.busy() && !tab.is_making() && !tab.is_searching()
        });
    }
}

#[test]
fn a_pdf_opens_as_pages() {
    let mut reader = reader(report());
    assert_eq!(reader.app.tab().view, View::Pages);
    assert!(reader.screen().contains("page 1 of 6"));
    reader.settle();
    assert!(reader.screen_page().contains('\u{10eeee}'));

    reader.press("J J");
    assert_eq!(reader.page(), Some(2));
    assert!(reader.screen().contains("page 3 of 6"));
    reader.press("K");
    assert_eq!(reader.page(), Some(1));
    // From somewhere on a page, back to its top first.
    reader.press("j j j j j j K");
    assert_eq!(reader.page(), Some(1));
    reader.press("G");
    assert_eq!(reader.page(), Some(5));
}

#[test]
fn pages_never_appear_empty_first() {
    let mut reader = reader(report());
    reader.settle();
    reader.app.page_patience = Duration::from_secs(20);
    reader.app.motion = true;
    for keys in ["i", "G", "g g"] {
        reader.press(keys);
        while reader.app.glide.is_some() {
            assert!(reader.screen_page().contains('\u{10eeee}'), "during {keys}");
            reader.draw();
        }
        assert!(reader.screen_page().contains('\u{10eeee}'), "after {keys}");
    }
    reader.press("/");
    for letter in ["n", "e", "e", "d", "l", "e"] {
        reader.type_text(letter);
        assert!(reader.screen_page().contains('\u{10eeee}'), "at {letter}");
    }
}

#[test]
fn a_search_stays_where_it_is_until_it_finds_something() {
    let mut reader = reader(report());
    let done = |reader: &Reader| !reader.app.tab().is_searching();
    reader.press("/").type_text("need");
    reader.wait_until("the search", done);
    assert_eq!(reader.page(), Some(3));
    let scroll = reader.app.tab().scroll;
    for letter in ["l", "e"] {
        reader.type_text(letter);
        assert_eq!(reader.app.tab().scroll, scroll, "at {letter}");
    }
    // With nothing to find, or a hit in sight of where it began, it goes back.
    reader.type_text("x");
    reader.wait_until("the search", done);
    assert_eq!(reader.page(), Some(0));
    reader.press("backspace");
    reader.wait_until("the search", done);
    assert_eq!(reader.page(), Some(3));
    for _ in 0.."needle".len() {
        reader.press("backspace");
    }
    assert_eq!(reader.page(), Some(0));
}

#[test]
fn the_table_of_contents_leads_to_pages() {
    let mut reader = reader(report());
    reader.press("o");
    assert!(reader.screen().contains("Middle"));
    reader.press("] ]");
    assert_eq!(reader.app.tab().current_heading(), Some(1));
    assert_eq!(reader.page(), Some(2));

    reader.press("@").type_text("page 5").press("enter");
    assert_eq!(reader.page(), Some(4));
    assert_eq!(reader.app.tab().current_heading(), Some(1));
}

#[test]
fn searching_goes_through_all_pages() {
    let mut reader = reader(report());
    reader.press("/").type_text("needle");
    reader.wait_until("the search", |reader| !reader.app.tab().is_searching());
    reader.press("enter");
    assert_eq!(reader.page(), Some(3));
    assert!(reader.screen().contains("1 of 2"));
    reader.press("n");
    assert_eq!(reader.page(), Some(5));
    assert!(reader.screen().contains("2 of 2"));
    reader.press("n");
    assert_eq!(reader.page(), Some(3));

    reader.press("esc");
    let sheets = reader.app.tab().sheets.as_ref().expect("pages");
    assert_eq!(sheets.hits_on(3).1.len(), 0);

    reader.press("/").type_text("nowhere");
    reader.wait_until("the search", |reader| !reader.app.tab().is_searching());
    reader.press("enter");
    assert_eq!(reader.toast(), "no matches for nowhere");
}

#[test]
fn a_search_starts_from_the_page_being_read() {
    let mut reader = reader(report());
    reader.press("J J J J /").type_text("needle");
    reader.wait_until("the search", |reader| !reader.app.tab().is_searching());
    reader.press("enter");
    assert_eq!(reader.page(), Some(5));
    assert!(reader.screen().contains("2 of 2"));
}

#[test]
fn the_mouse_selects_text_on_pages() {
    let mut reader = reader(report());
    reader.press("J J J");
    let (from, to) = (reader.cell(3, 72.0, 89.0), reader.cell(3, 126.0, 109.0));
    reader
        .mouse(MouseEventKind::Down(MouseButton::Left), from)
        .mouse(MouseEventKind::Drag(MouseButton::Left), to);
    assert_eq!(
        reader.marked(),
        "This is the fourth page of the report, which has a needle"
    );
    reader.mouse(MouseEventKind::Up(MouseButton::Left), to);
    assert!(reader.toast().starts_with("copied"));
    // It holds on to the text, not the cells.
    reader.press("+");
    assert!(reader.marked().ends_with("has a needle"));
    reader.press("esc");
    assert_eq!(reader.marked(), "");

    let word = reader.cell(3, 105.0, 101.0);
    reader.click(word).click(word);
    assert_eq!(reader.marked(), "needle");
    reader.click(word);
    assert!(reader.marked().starts_with("This is the fourth"));
    // A single click elsewhere lets go.
    let margin = reader.cell(3, 400.0, 200.0);
    reader.click(margin);
    assert_eq!(reader.marked(), "");
}

#[test]
fn links_on_pages_work_like_any_other() {
    let mut reader = reader(report());
    let link = reader.cell(0, 90.0, 189.0);
    reader.mouse(MouseEventKind::Moved, link);
    assert!(reader.screen().contains("A note on the third page."));
    assert!(reader.screen().contains(" page 3 "), "{}", reader.screen());

    reader.click(link);
    assert_eq!(reader.page(), Some(2));
    let sheets = reader.app.tab().sheets.as_ref().expect("pages");
    let note = sheets.line_at(2, 480.0).expect("a page");
    let tab = reader.app.tab();
    assert!((tab.scroll..tab.scroll + tab.height).contains(&note));

    reader.press("b");
    assert_eq!((reader.page(), reader.app.tab().scroll), (Some(0), 0));
    reader.press("f a");
    assert_eq!(reader.page(), Some(2));
}

#[test]
fn text_and_pages_stay_at_the_same_place() {
    let mut reader = reader(report()).resize(100, 8);
    reader.press("J J J p");
    reader.settle();
    assert_eq!(reader.app.tab().view, View::Rendered);
    let first_line = reader.screen_page();
    assert!(
        first_line.trim_start().starts_with("This is the fourth"),
        "{first_line}"
    );
    // The text is all there, scrolled past or not.
    reader.press("g g");
    assert!(reader.screen_page().contains("This is the first page"));

    reader.press("J J").press("p");
    assert_eq!(reader.app.tab().view, View::Pages);
    reader.press("p p");
    assert_eq!(reader.app.tab().view, View::Pages);
}

#[test]
fn without_graphics_a_pdf_is_read_as_text() {
    let mut reader = Reader::with(opened_pdf(report()), narrow(), None);
    reader.settle();
    assert_eq!(reader.app.tab().view, View::Rendered);
    assert!(
        reader
            .screen_page()
            .contains("This is the first page of the report.")
    );
    reader.press("p");
    assert_eq!(reader.toast(), "pages need a terminal that shows pictures");
    // A message goes before anything else on the status line.
    let reader = reader.resize(46, 10);
    let screen = reader.screen();
    assert!(
        screen.contains("pages need a terminal that shows pictures"),
        "{screen}"
    );

    let blank = {
        let mut builder = Builder::new();
        let page = builder.page("", LETTER, "");
        builder.finish(&[page], "")
    };
    let mut reader = Reader::with(opened_pdf(blank), narrow(), None);
    reader.settle();
    assert!(reader.screen().contains("this PDF has no text"));
}

#[test]
fn markdown_shows_how_it_would_print() {
    let mut reader = Reader::with(opened(&long_document(60)), narrow(), Some(kitty()));
    reader.press("/").type_text("section 40").press("enter esc");
    reader.press("p");
    reader.settle();
    assert_eq!(reader.app.tab().view, View::Pages);
    let count = |reader: &Reader| {
        let sheets = reader.app.tab().sheets.as_ref().expect("pages");
        sheets.page_count()
    };
    let title = |reader: &Reader| {
        let tab = reader.app.tab();
        let at = tab.current_heading().expect("a heading");
        tab.outline()[at].title.clone()
    };
    let near = |title: &str| {
        let number = title.rsplit(' ').next().and_then(|n| n.parse::<i32>().ok());
        assert!(number.is_some_and(|n| (39..=41).contains(&n)), "{title}");
    };
    near(&title(&reader));

    // It follows edits and the theme without leaving the page.
    let (pages, page) = (count(&reader), reader.page());
    reader.app.tab_mut().update(long_document(120));
    reader.draw();
    assert!(reader.app.tab().is_making());
    reader.settle();
    assert!(count(&reader) > pages);
    assert_eq!(reader.page(), page);
    let made_from = |reader: &Reader| {
        let sheets = reader.app.tab().sheets.as_ref().expect("pages");
        sheets.made_from
    };
    let before = made_from(&reader);
    reader.press("t").type_text("silk-light").press("enter");
    reader.settle();
    assert_ne!(made_from(&reader), before);

    reader.press("p");
    assert_eq!(reader.app.tab().view, View::Rendered);
    near(&title(&reader));
}

#[test]
fn a_document_that_cannot_be_printed_says_so_once() {
    let mut reader = Reader::with(
        opened("---\ntitle: [\n---\n\ntext\n"),
        narrow(),
        Some(kitty()),
    );
    reader.press("p");
    reader.settle();
    assert_eq!(reader.app.tab().view, View::Rendered);
    assert!(
        reader.toast().starts_with("can't print this"),
        "{}",
        reader.toast()
    );
    reader.draw();
    assert!(!reader.app.tab().is_making());
}

#[test]
fn headings_stand_in_for_a_missing_table_of_contents() {
    let page = |title: &str| {
        let body = "Plain text in the usual size, long enough to be what most of this is.";
        show(72.0, 700.0, 18.0, title) + &show_lines(72.0, 660.0, &[body, body, body])
    };
    let contents = [page("Apples"), page("Oranges"), page("Pears")];
    let mut reader = reader(crate::render::pages::fixtures::pages(&contents));
    reader.settle();
    let tab = reader.app.tab();
    let outline: Vec<_> = tab
        .outline()
        .iter()
        .map(|item| (item.title.as_str(), item.block_index))
        .collect();
    assert_eq!(outline, [("Apples", 0), ("Oranges", 1), ("Pears", 2)]);
    // Looking every one of them up takes long in a book of 10,000 pages.
    let sheets = tab.sheets.as_ref().expect("pages");
    assert_eq!(sheets.guesses(), 2, "only what is on screen is looked up");
    reader.press("] ]");
    assert_eq!(reader.page(), Some(1));
}

#[test]
fn a_pdf_is_found_again_where_it_was_left() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("report.pdf");
    std::fs::write(&path, report()).expect("write");
    let open = || {
        let document = docs::Closed::file(&path).open(None).expect("readable");
        Reader::with(document, narrow(), Some(kitty()))
    };
    let mut reader = open();
    reader.press("J J J J p");
    reader.settle();
    assert_eq!(reader.app.tab().view, View::Rendered);
    // Saved as a page, even while reading the text.
    reader.app.remember_position(reader.app.active);
    let session = reader.app.session(ReaderSession::default());

    let mut reader = open();
    reader.app.restore_session(session, None);
    reader.app.tab_mut().invalidate();
    reader.draw();
    assert_eq!(reader.page(), Some(4));
}

#[test]
fn a_new_version_of_a_pdf_keeps_the_page() {
    let mut reader = reader(report());
    reader.press("J J J");
    reader.settle();
    let id = |reader: &Reader| reader.app.tab().sheets.as_ref().map(|sheets| sheets.id);
    let old = id(&reader);
    reader.app.tab_mut().refresh(opened_pdf(report()));
    reader.draw();
    assert_ne!(id(&reader), old);
    assert_eq!(reader.page(), Some(3));
}

/// Watching a directory on macOS starts with what just happened there.
#[test]
fn a_new_version_does_not_stop_a_link_to_a_page() {
    let mut reader = reader(report());
    let third = Position {
        block: 2,
        offset: 0,
    };
    reader.app.tab_mut().jump = Some(Jump::Page(third));
    reader.app.tab_mut().refresh(opened_pdf(report()));
    reader.draw();
    assert_eq!(reader.page(), Some(2));
}

#[test]
fn links_from_markdown_can_name_a_page() {
    let dir = project(&[("a.md", "[third](report.pdf#page=3)\n")]);
    std::fs::write(dir.path().join("report.pdf"), report()).expect("write");
    let document = docs::Closed::file(&dir.path().join("a.md"))
        .open(None)
        .expect("readable");
    let mut reader = Reader::with(document, narrow(), Some(kitty()));
    let link = reader.find("third");
    reader.click(link);
    reader.draw();
    assert_eq!(reader.page(), Some(2), "{}", reader.screen());
    reader.press("b");
    reader.find("third");
}

#[test]
fn a_smaller_window_keeps_the_page() {
    let mut reader = reader(report());
    reader.press("J J J");
    let mut reader = reader.resize(50, 20);
    assert_eq!(reader.page(), Some(3));
    reader.press("+ + -");
    assert_eq!(reader.page(), Some(3));
}

#[test]
fn the_text_of_a_pdf_shows_its_figures_in_either_colors() {
    let mut builder = Builder::new();
    let drawing = "0 0 1 RG 2 w 100 500 m 150 560 200 540 250 600 c S \
                   100 500 m 160 620 l S 160 620 m 200 510 l S 200 510 m 300 640 l S ";
    let text = show_lines(72.0, 700.0, &["Something to read before the figure."])
        + drawing
        + &show(72.0, 460.0, 10.0, "Figure 1: How it went.");
    let page = builder.page(&text, LETTER, "");
    let mut reader = Reader::with(
        opened_pdf(builder.finish(&[page], "")),
        narrow(),
        Some(kitty()),
    );
    reader.settle();
    reader.press("p");
    reader.settle();
    assert_eq!(reader.app.tab().view, View::Rendered);
    let [figure] = &reader.app.tab().layout.figures[..] else {
        panic!("{}", reader.screen());
    };
    // 200 points, 5 to a cell.
    assert!((38..=44).contains(&figure.cols), "{}", figure.cols);
    let themed = reader.app.tab().figure_keys.clone();

    reader.press("i");
    reader.settle();
    assert_eq!(reader.app.tab().layout.figures.len(), 1);
    assert_ne!(reader.app.tab().figure_keys, themed);
}

#[test]
fn a_locked_pdf_asks_for_its_password() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (notes, report) = (dir.path().join("notes.md"), dir.path().join("report.pdf"));
    std::fs::write(&notes, "See [the report](report.pdf).").expect("write");
    std::fs::write(&report, locked("open q sesame")).expect("write");
    let document = docs::Closed::file(&notes).open(None).expect("readable");
    let mut reader = Reader::with(document, narrow(), None);

    reader
        .app
        .follow(&LinkTarget::Url("report.pdf".to_string()));
    reader.draw();
    let screen = reader.screen();
    assert!(screen.contains("password for report.pdf:"), "{screen}");
    reader.app.on_paste("wrong\n");
    reader.draw();
    let screen = reader.screen();
    assert!(screen.contains("report.pdf: \u{2022}\u{2022}\u{2022}\u{2022}\u{2022}"));
    assert!(!screen.contains("wrong"), "never shown");
    reader.press("enter");
    assert!(reader.screen().contains("wrong password for report.pdf:"));

    // Letters are typed, not taken for keys.
    reader.type_text("open q sesame").press("enter");
    reader.settle();
    assert_eq!(reader.screen_page().trim(), "secret");
    assert_eq!(reader.app.tabs.len(), 1);

    // It's there again without asking, and so is its next version.
    reader.press("b F");
    reader.settle();
    assert_eq!(reader.screen_page().trim(), "secret");
    reader.app.reload(0);
    assert!(reader.app.unlock.is_none());

    // Never mind.
    reader.app.passwords.clear();
    reader.press("b F").press("esc");
    assert!(!reader.screen().contains("password for"));
}
