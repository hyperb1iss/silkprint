//! Documents that are not Markdown, from files, pipes, and the network.

use base64::Engine as _;
use pretty_assertions::assert_eq;

use super::*;
use crate::render::pages::fixtures::{locked, text_page};
use crate::render::terminal::model::LinkTarget;

const RED: [u8; 3] = [200, 40, 90];

/// A PNG of one color.
fn picture(color: [u8; 3]) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(100, 100, image::Rgb(color))
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("png");
    png.into_inner()
}

/// A web page with a picture in it.
fn page() -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(picture(RED));
    format!(
        "<!doctype html><title>A page</title><h1>Welcome</h1><p>Some words.</p>\
         <img alt=\"red\" src=\"data:image/png;base64,{data}\">"
    )
}

fn piped() -> (std::sync::mpsc::Sender<Vec<u8>>, Reader) {
    let (tx, chunks) = channel();
    let mut reader = Reader::with(opened(""), settings(), Some(Picker::halfblocks()));
    reader.app.stream = Some(Stream::of(chunks));
    (tx, reader)
}

impl Reader {
    fn with_pictures(path: &Path) -> Self {
        let document = docs::Closed::file(path).open(None).expect("readable");
        Self::with(document, settings(), Some(Picker::halfblocks()))
    }

    fn shows(&mut self, [r, g, b]: [u8; 3]) -> bool {
        self.wait_until("the pictures", |reader| !reader.app.figures.busy());
        self.draw();
        let color = Color::Rgb(r, g, b);
        let cells = &self.terminal.backend().buffer().content;
        cells
            .iter()
            .any(|cell| cell.fg == color || cell.bg == color)
    }
}

#[test]
fn links_open_every_kind_of_document() {
    let dir = project(&[
        ("a.md", "# A\n"),
        ("page.html", &page()),
        ("data.json", "{\"answer\": 42}"),
        ("main.rs", "fn main() {}\n"),
        ("NOTES", "plain words\n"),
        ("t.csv", "name,size\nx,1\n"),
        ("disk", "\u{0}\u{1}\u{2}"),
    ]);
    let mut reader = Reader::file(&dir.path().join("a.md"));
    for (link, shown) in [
        ("page.html", "Some words."),
        ("data.json", "42"),
        ("main.rs", "fn main() {}"),
        ("NOTES", "plain words"),
        ("t.csv", "size"),
    ] {
        reader.app.follow(&LinkTarget::Url(link.to_string()));
        reader.draw();
        reader.find(shown);
        reader.press("b");
        assert_eq!(reader.app.tab().title, "A");
    }
    assert!(reader.app.local_target("disk").is_none());

    // Lists are for things to read.
    let listed: Vec<String> = files::list_dir(dir.path())
        .into_iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.name)
        .collect();
    assert_eq!(listed, ["a.md", "page.html", "t.csv"]);
}

#[test]
fn pictures_inside_a_document_are_drawn() {
    let dir = project(&[("page.html", &page())]);
    let mut reader = Reader::with_pictures(&dir.path().join("page.html"));
    assert!(reader.shows(RED));
}

#[test]
fn a_picture_is_drawn_again_when_it_changes() {
    let dir = project(&[]);
    let path = dir.path().join("a.png");
    std::fs::write(&path, picture(RED)).expect("write");
    let mut reader = Reader::with_pictures(&path);
    assert!(reader.shows(RED));

    let green = [40, 200, 90];
    std::fs::write(&path, picture(green)).expect("write");
    reader.app.reload(0);
    reader.draw();
    assert!(reader.shows(green));
}

#[test]
fn a_piped_document_opens_once_all_of_it_is_there() {
    let dir = project(&[("b.md", "# Beta\n")]);
    let (tx, mut reader) = piped();
    let page = page();
    let (head, tail) = page.split_at(60);
    tx.send(head.as_bytes().to_vec()).expect("send");
    reader.draw();
    assert!(reader.app.is_streaming());
    assert_eq!(reader.screen_page().trim(), "", "no half a page");

    tx.send(tail.as_bytes().to_vec()).expect("send");
    drop(tx);
    reader.draw();
    reader.find("Some words.");
    assert_eq!(reader.app.tab().title, "Welcome");
    assert!(reader.shows(RED));

    // There's no other copy of it, so it has to be kept.
    let link = LinkTarget::Url("b.md".to_string());
    reader.app.tab_mut().base_dir = Some(dir.path().to_path_buf());
    reader.app.follow(&link);
    reader.draw();
    assert_eq!(reader.app.tab().title, "Beta");
    reader.press("b");
    reader.find("Some words.");
    assert!(reader.shows(RED));
}

#[test]
fn a_document_from_the_pipe_waits_in_the_history() {
    let dir = project(&[("b.md", "# Beta\n")]);
    let (tx, mut reader) = piped();
    tx.send(b"{\"answer\":".to_vec()).expect("send");
    reader.draw();
    reader.app.tab_mut().base_dir = Some(dir.path().to_path_buf());
    reader.app.follow(&LinkTarget::Url("b.md".to_string()));
    tx.send(b" 42}".to_vec()).expect("send");
    drop(tx);
    reader.draw();
    assert_eq!(reader.app.tab().title, "Beta");
    reader.press("b");
    reader.find("42");
}

#[test]
fn a_piped_pdf_is_a_pdf() {
    let (tx, mut reader) = piped();
    tx.send(text_page("on paper")).expect("send");
    drop(tx);
    reader.draw();
    assert!(reader.app.tab().came_as_pages());

    let (tx, mut reader) = piped();
    tx.send(locked("sesame")).expect("send");
    drop(tx);
    reader.draw();
    assert!(reader.screen().contains("password for this:"));
    reader.type_text("nope").press("enter");
    assert!(reader.screen().contains("wrong password for this:"));
    reader.type_text("sesame").press("enter");
    assert!(reader.app.tab().came_as_pages());
    assert_eq!(reader.app.tabs.len(), 1);
}

#[test]
fn a_pipe_with_nothing_to_read_says_what_it_is() {
    let (tx, mut reader) = piped();
    tx.send(b"\x7fELF\x02\x01\x01\0".to_vec()).expect("send");
    // It could go on forever.
    reader.draw();
    assert!(!reader.app.is_streaming());
    assert_eq!(reader.toast(), "can't read this, it's a compiled program");
}

#[test]
fn a_locked_pdf_from_the_network_takes_a_password_too() {
    let mut reader = Reader::with(
        fetched("# Remote\n", "https://example.com/README.md"),
        settings(),
        None,
    );
    let closed = docs::Closed::Bytes {
        name: Some("report.pdf".to_string()),
        bytes: Arc::new(locked("sesame")),
        url: Some(url::Url::parse("https://example.com/report.pdf").expect("url")),
    };
    let (tx, fetch) = docs::Fetch::pending(docs::Arrival::Follow(None));
    reader.app.tab_mut().fetch = Some(fetch);
    tx.send(closed.open(None)).expect("send");
    reader.draw();
    assert!(reader.screen().contains("password for report.pdf:"));
    reader.type_text("sesame").press("enter");
    assert!(reader.app.tab().came_as_pages());

    // Back and forward don't fetch anything again.
    reader.press("b");
    assert_eq!(reader.app.tab().title, "Remote");
    reader.press("F");
    assert!(reader.app.tab().came_as_pages());
    assert!(reader.app.tab().fetch.is_none());
}

#[test]
fn web_pages_lead_to_other_pages_of_the_same_site() {
    let reader = |url| Reader::with(fetched("# T\n", url), settings(), None);
    let page = reader("https://example.com/wiki/Rust");
    for link in [
        "/wiki/Ferris",
        "/wiki/St._Petersburg",
        "/wiki/Rust_1.85",
        "/index.php?title=Crab",
        "Ferris.html#shell",
        "paper.pdf",
        "/",
    ] {
        assert!(page.app.remote_target(link).is_some(), "{link}");
    }
    for link in ["https://example.org/", "app.exe", "http://example.com/a.md"] {
        assert!(page.app.remote_target(link).is_none(), "{link}");
    }
    // An address without an extension means less in a README.
    let readme = reader("https://example.com/o/r/README.md");
    assert!(readme.app.remote_target("demo").is_none());
    assert!(readme.app.remote_target("src/main.rs").is_some());
}

#[test]
fn pictures_in_a_table_are_next_to_each_other() {
    let green = [20, 220, 90];
    let dir = project(&[(
        "a.md",
        "| ![one](red.png) | [![two](green.png)](https://x.io) |\n|:-:|:-:|\n| left | right |\n\nend\n",
    )]);
    std::fs::write(dir.path().join("red.png"), picture(RED)).expect("write");
    std::fs::write(dir.path().join("green.png"), picture(green)).expect("write");
    let mut reader = Reader::with_pictures(&dir.path().join("a.md"));
    assert!(reader.shows(RED) && reader.shows(green));

    let buffer = reader.terminal.backend().buffer().clone();
    let start_of = |[r, g, b]: [u8; 3]| {
        let color = Color::Rgb(r, g, b);
        let found = buffer.content.iter().position(|cell| cell.fg == color);
        buffer.pos_of(found.expect("a picture"))
    };
    let (red, other) = (start_of(RED), start_of(green));
    assert!(red.1 == other.1 && red.0 < other.0, "{red:?} {other:?}");
    assert!(!reader.screen().contains("[one]"));
    assert!(reader.screen().contains("left"));

    reader.press("f");
    let hints = reader.app.hints.as_ref().expect("hints");
    assert_eq!(hints.marks.len(), 1, "one for the whole picture");
}

#[test]
fn a_picture_in_a_table_that_is_not_there_leaves_its_name() {
    let dir = project(&[(
        "a.md",
        "| ![one](gone.png) | text |\n|---|---|\n| a | b |\n",
    )]);
    let mut reader = Reader::with_pictures(&dir.path().join("a.md"));
    reader.wait_until("the pictures", |reader| !reader.app.figures.busy());
    reader.draw();
    assert!(reader.screen().contains("[one]"), "{}", reader.screen());
}
