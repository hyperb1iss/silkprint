//! Reads EPUB books: the chapters in order, joined into one document.

use std::collections::{HashMap, HashSet};

use scraper::{ElementRef, Html};

use super::archive::{Archive, parent, resolve};
use super::article;
use super::css::Css;
use super::html::{self, Host, elements, percent_decode, read_page, safe_url, scheme, text_of};
use super::markup::{Block, Inlines, Link, to_markdown};
use super::{Assets, Converted, Malformed, Metadata, text, xml};

const FORMAT: &str = "an EPUB book";

/// Algorithms that only scramble embedded fonts, which are not used here.
const FONT_SCRAMBLING: &[&str] = &[
    "http://www.idpf.org/2008/embedding",
    "http://ns.adobe.com/pdf/enc#RC",
];

/// A page takes many times its size once it is parsed. Few whole books have
/// this much text.
const MAX_PAGE_BYTES: u64 = 16 * 1024 * 1024;

pub fn convert(bytes: &[u8]) -> Result<Converted, Malformed> {
    let malformed = |message: String| Malformed {
        format: FORMAT,
        message,
    };
    let mut archive = Archive::open(bytes).map_err(malformed)?;
    refuse_encrypted(&mut archive).map_err(malformed)?;
    let package = Package::read(&mut archive).map_err(malformed)?;
    let contents = package.contents(&mut archive);

    let mut reader = Library {
        archive: &mut archive,
        assets: Assets::default(),
        images: HashMap::new(),
        chapters: package.chapters.iter().cloned().collect(),
        page: String::new(),
    };
    let mut sheets: HashMap<String, String> = HashMap::new();
    let mut numbering = 0;
    let mut chapters = Vec::with_capacity(package.chapters.len());
    let mut failure = None;
    for path in &package.chapters {
        let page = match reader.archive.read_up_to(MAX_PAGE_BYTES, path) {
            Ok(Some(bytes)) => parse_xhtml(&bytes),
            Ok(None) => continue,
            Err(message) => {
                failure.get_or_insert(message);
                continue;
            }
        };
        // Both renderers build a table of contents from the headings, so the
        // book's own would only repeat it. A chapter can share its page.
        let mut contents_list = HashSet::new();
        if package.is_contents_page(path) {
            contents_list = article::marked_navigation(&page);
            if article::is_only_links(&page, &contents_list) {
                continue;
            }
        }
        let css = reader.styles(&page, path, &mut sheets);
        reader.page.clone_from(path);
        let mut blocks = vec![Block::Anchor(path.clone())];
        blocks.extend(read_page(
            &page,
            &css,
            &contents_list,
            &mut numbering,
            &mut reader,
        ));
        chapters.push(Chapter {
            path: path.clone(),
            blocks,
        });
    }
    let empty = chapters
        .iter()
        .flat_map(|chapter| &chapter.blocks)
        .all(|block| matches!(block, Block::Anchor(_)));
    if empty {
        return Err(malformed(failure.unwrap_or_else(|| {
            "It lists no chapters with anything to read.".to_string()
        })));
    }
    title_chapters(&mut chapters, &contents);
    for chapter in &mut chapters {
        title_numbered(&mut chapter.blocks);
    }

    let blocks: Vec<Block> = chapters
        .into_iter()
        .flat_map(|chapter| chapter.blocks)
        .collect();
    Ok(Converted {
        body: to_markdown(&blocks),
        metadata: package.metadata,
        assets: reader.assets,
    })
}

struct Chapter {
    path: String,
    blocks: Vec<Block>,
}

/// Bought books keep their text encrypted, and no error is clearer than
/// saying so.
fn refuse_encrypted(archive: &mut Archive<'_>) -> Result<(), String> {
    let Some(bytes) = archive.read_up_to(MAX_PAGE_BYTES, "META-INF/encryption.xml")? else {
        return Ok(());
    };
    let page = parse_xhtml(&bytes);
    let locked = elements(page.tree.root())
        .filter(|element| local_name(*element) == "encryptionmethod")
        .filter_map(|element| element.value().attr("algorithm"))
        .any(|algorithm| !FONT_SCRAMBLING.contains(&algorithm));
    if locked {
        return Err(
            "The book is copy-protected (DRM), so only the store's own reader can open it."
                .to_string(),
        );
    }
    Ok(())
}

// ─── Package ─────────────────────────────────────────────────────

#[derive(Debug, Default)]
struct Package {
    metadata: Metadata,
    /// Paths of the content documents in reading order.
    chapters: Vec<String>,
    navigation: Option<String>,
    ncx: Option<String>,
    /// Pages the book itself calls its table of contents.
    contents_pages: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    level: usize,
    title: String,
    path: String,
    fragment: String,
}

impl Package {
    fn read(archive: &mut Archive<'_>) -> Result<Self, String> {
        let path = package_path(archive)?;
        let bytes = archive
            .read_up_to(MAX_PAGE_BYTES, &path)?
            .ok_or_else(|| format!("The book's index, {path}, is missing."))?;
        let page = parse_xhtml(&bytes);
        let folder = parent(&path);
        let locate = |href: &str| {
            let file = href.split('#').next().unwrap_or_default();
            resolve(folder, &percent_decode(file))
        };

        let mut package = Self::default();
        let mut items: HashMap<&str, (String, &str)> = HashMap::new();
        let mut documents = Vec::new();
        let mut spine = Vec::new();
        let mut authors: Vec<String> = Vec::new();
        for element in elements(page.tree.root()) {
            let value = element.value();
            let words = || {
                let text = text_of(*element);
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                (!text.is_empty()).then_some(text)
            };
            match value.name() {
                "dc:title" if package.metadata.title.is_none() => {
                    package.metadata.title = words();
                }
                "dc:creator" => authors.extend(words()),
                "dc:date" if package.metadata.date.is_none() => {
                    // Only the day matters, not the second it was packaged.
                    package.metadata.date =
                        words().map(|date| date.split('T').next().unwrap_or_default().to_string());
                }
                "dc:language" if package.metadata.lang.is_none() => {
                    package.metadata.lang = words();
                }
                _ => {}
            }
            match local_name(element) {
                "item" => {
                    let (Some(id), Some(path)) =
                        (value.attr("id"), value.attr("href").and_then(locate))
                    else {
                        continue;
                    };
                    let kind = value.attr("media-type").unwrap_or_default();
                    let is_navigation = value
                        .attr("properties")
                        .is_some_and(|names| names.split_whitespace().any(|name| name == "nav"));
                    if is_navigation {
                        package.navigation = Some(path.clone());
                    } else if kind.contains("html") {
                        documents.push(path.clone());
                    } else if kind.contains("dtbncx") {
                        package.ncx = Some(path.clone());
                    }
                    items.insert(id, (path, kind));
                }
                "itemref" => spine.extend(value.attr("idref")),
                "reference" if value.attr("type") == Some("toc") => {
                    package
                        .contents_pages
                        .extend(value.attr("href").and_then(locate));
                }
                _ => {}
            }
        }
        package.metadata.author = (!authors.is_empty()).then(|| authors.join(", "));
        package.chapters = spine
            .into_iter()
            .filter_map(|id| items.get(id))
            .filter(|(_, kind)| kind.contains("html") || kind.contains("xml") || kind.is_empty())
            .map(|(path, _)| path.clone())
            .collect();
        if package.chapters.is_empty() {
            package.chapters = documents;
        }
        let mut seen = HashSet::new();
        package.chapters.retain(|path| seen.insert(path.clone()));
        Ok(package)
    }

    /// Whether the book says that its table of contents is on this page.
    fn is_contents_page(&self, path: &String) -> bool {
        self.chapters.len() > 1
            && (self.navigation.as_ref() == Some(path) || self.contents_pages.contains(path))
    }

    /// The table of contents, flattened.
    fn contents(&self, archive: &mut Archive<'_>) -> Vec<Entry> {
        let mut read = |path: &Option<String>| {
            let path = path.as_ref()?;
            let bytes = archive.read_up_to(MAX_PAGE_BYTES, path).ok()??;
            Some((path.clone(), parse_xhtml(&bytes)))
        };
        let from_navigation = read(&self.navigation)
            .map(|(path, page)| navigation_entries(&page, parent(&path), &path))
            .filter(|entries| !entries.is_empty());
        from_navigation
            .or_else(|| read(&self.ncx).map(|(path, page)| ncx_entries(&page, parent(&path))))
            .unwrap_or_default()
    }
}

fn package_path(archive: &mut Archive<'_>) -> Result<String, String> {
    if let Some(bytes) = archive.read_up_to(MAX_PAGE_BYTES, "META-INF/container.xml")? {
        let page = parse_xhtml(&bytes);
        let path = elements(page.tree.root())
            .filter(|element| local_name(*element) == "rootfile")
            .find_map(|element| resolve("", element.value().attr("full-path")?));
        if let Some(path) = path {
            return Ok(path);
        }
    }
    archive
        .find_extension(".opf")
        .ok_or_else(|| "It has no index of its chapters.".to_string())
}

fn entry(folder: &str, page: &str, href: &str, title: &str, level: usize) -> Option<Entry> {
    let (file, fragment) = href.split_once('#').unwrap_or((href, ""));
    let path = if file.is_empty() {
        page.to_string()
    } else {
        resolve(folder, &percent_decode(file))?
    };
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then(|| Entry {
        level: level.max(1),
        title,
        path,
        fragment: percent_decode(fragment),
    })
}

fn navigation_entries(page: &Html, folder: &str, path: &str) -> Vec<Entry> {
    let navs: Vec<ElementRef<'_>> = elements(page.tree.root())
        .filter(|element| element.value().name() == "nav")
        .collect();
    let contents = navs
        .iter()
        .find(|nav| nav.value().attr("epub:type") == Some("toc"))
        .or(navs.first());
    let Some(nav) = contents else {
        return Vec::new();
    };
    elements(**nav)
        .filter(|element| element.value().name() == "a")
        .filter_map(|link| {
            let level = link
                .ancestors()
                .take_while(|around| around.id() != nav.id())
                .filter_map(ElementRef::wrap)
                .filter(|around| around.value().name() == "ol")
                .count();
            entry(
                folder,
                path,
                link.value().attr("href")?,
                &text_of(*link),
                level,
            )
        })
        .collect()
}

fn ncx_entries(page: &Html, folder: &str) -> Vec<Entry> {
    elements(page.tree.root())
        .filter(|element| local_name(*element) == "navpoint")
        .filter_map(|point| {
            let child = |name: &str| {
                point
                    .child_elements()
                    .find(|child| local_name(*child) == name)
            };
            let level = point
                .ancestors()
                .filter_map(ElementRef::wrap)
                .filter(|around| local_name(*around) == "navpoint")
                .count();
            let href = child("content")?.value().attr("src")?;
            entry(folder, "", href, &text_of(*child("navlabel")?), level + 1)
        })
        .collect()
}

// ─── Chapter titles ──────────────────────────────────────────────

/// Give every chapter in the table of contents a heading.
///
/// Many books set their chapter titles as ordinary paragraphs, or as pictures.
/// Without a heading they would be missing from the outline.
fn title_chapters(chapters: &mut [Chapter], contents: &[Entry]) {
    let by_path: HashMap<String, usize> = chapters
        .iter()
        .enumerate()
        .map(|(idx, chapter)| (chapter.path.clone(), idx))
        .collect();
    let places: Vec<(&Entry, usize, Place)> = contents
        .iter()
        .filter_map(|entry| {
            let chapter = *by_path.get(&entry.path)?;
            Some((entry, chapter, place(&chapters[chapter], entry)?))
        })
        .collect();

    // Follow the levels the book's own headings use for the same depth.
    let mut levels: HashMap<usize, u8> = HashMap::new();
    for (entry, _, place) in &places {
        if let Place::Titled(level) = place {
            let known = levels.entry(entry.level).or_insert(*level);
            *known = (*known).min(*level);
        }
    }
    // Back to front, so that positions further ahead stay valid.
    for (entry, chapter, place) in places.into_iter().rev() {
        let level = levels
            .get(&entry.level)
            .copied()
            .unwrap_or_else(|| u8::try_from(entry.level.min(6)).unwrap_or(6));
        let heading = Block::Heading {
            level,
            content: Inlines::text(&entry.title),
        };
        let blocks = &mut chapters[chapter].blocks;
        match place {
            Place::Titled(_) => {}
            Place::Paragraph(idx) => blocks[idx] = heading,
            Place::Before(idx) => blocks.insert(idx, heading),
        }
    }
}

/// Turn lines such as "CHAPTER IV" into headings. Older conversions mark them
/// up as text and leave them out of the table of contents as well.
fn title_numbered(blocks: &mut [Block]) {
    let has_heading = blocks
        .iter()
        .filter(|block| !matches!(block, Block::Anchor(_) | Block::Rule))
        .take(3)
        .any(|block| matches!(block, Block::Heading { .. }));
    if has_heading {
        return;
    }
    for block in blocks {
        if let Block::Paragraph(content) = block
            && is_numbered_title(&content.plain())
        {
            *block = Block::Heading {
                level: 2,
                content: Inlines::text(content.plain()),
            };
        }
    }
}

fn is_numbered_title(text: &str) -> bool {
    const NAMES: &[&str] = &[
        "chapter",
        "part",
        "book",
        "letter",
        "act",
        "scene",
        "canto",
        "kapitel",
        "teil",
        "chapitre",
        "partie",
        "capítulo",
        "capitolo",
        "parte",
    ];
    let Some((name, number)) = text.split_once(' ') else {
        return false;
    };
    let number = number.trim_end_matches(['.', ':']);
    let is_roman = |text: &str| {
        text.chars()
            .all(|ch| "IVXLCDM".contains(ch.to_ascii_uppercase()))
    };
    let is_arabic = |text: &str| text.chars().all(|ch| ch.is_ascii_digit());
    NAMES.contains(&name.to_lowercase().as_str())
        && (1..=8).contains(&number.len())
        && (is_roman(number) || is_arabic(number))
}

/// How the start of a chapter shows its title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// With a heading of this level.
    Titled(u8),
    /// With an ordinary paragraph.
    Paragraph(usize),
    /// Not at all, so it goes in front of this block.
    Before(usize),
}

fn place(chapter: &Chapter, entry: &Entry) -> Option<Place> {
    let key = if entry.fragment.is_empty() {
        entry.path.clone()
    } else {
        format!("{}#{}", entry.path, entry.fragment)
    };
    let start = chapter
        .blocks
        .iter()
        .position(|block| matches!(block, Block::Anchor(anchor) if *anchor == key))?;
    let title = letters(&entry.title);
    let ahead = chapter.blocks[start..]
        .iter()
        .enumerate()
        .filter(|(_, block)| !matches!(block, Block::Anchor(_) | Block::Rule))
        .take(4);
    let mut first = None;
    for (offset, block) in ahead {
        first.get_or_insert(start + offset);
        match block {
            Block::Heading { level, .. } => return Some(Place::Titled(*level)),
            Block::Paragraph(content) if letters(&content.plain()) == title => {
                return Some(Place::Paragraph(start + offset));
            }
            _ => {}
        }
    }
    Some(Place::Before(first?))
}

/// Text reduced to what two spellings of a title have in common.
fn letters(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// ─── Chapters ────────────────────────────────────────────────────

/// The files around the chapter being read.
struct Library<'a, 'b> {
    archive: &'b mut Archive<'a>,
    assets: Assets,
    /// URL given to each image read so far, or `None` when it was unusable.
    images: HashMap<String, Option<String>>,
    chapters: HashSet<String>,
    page: String,
}

impl Library<'_, '_> {
    fn styles(&mut self, page: &Html, path: &str, sheets: &mut HashMap<String, String>) -> Css {
        let mut css = Css::default();
        for element in elements(page.tree.root()) {
            let value = element.value();
            if value.name() == "style" {
                css.add(&element.text().collect::<String>());
            }
            let is_sheet = value.name() == "link"
                && value
                    .attr("rel")
                    .is_some_and(|rel| rel.contains("stylesheet"));
            let sheet = is_sheet
                .then(|| value.attr("href"))
                .flatten()
                .and_then(|href| resolve(parent(path), &percent_decode(href)));
            if let Some(sheet) = sheet {
                let archive = &mut *self.archive;
                let source = sheets.entry(sheet).or_insert_with_key(|sheet| {
                    let bytes = archive.read_up_to(MAX_PAGE_BYTES, sheet).ok().flatten();
                    bytes.map_or_else(String::new, |bytes| text::decode(&bytes, None))
                });
                css.add(source);
            }
        }
        css
    }
}

impl Host for Library<'_, '_> {
    fn image(&mut self, src: &str) -> Option<String> {
        if let Some((name, bytes)) = html::data_uri(src) {
            return Some(self.embed(&name, bytes));
        }
        // A book is complete in itself. An image elsewhere is a tracker.
        if scheme(src).is_some() {
            return None;
        }
        let file = src.split(['#', '?']).next().unwrap_or_default();
        let path = resolve(parent(&self.page), &percent_decode(file))?;
        if let Some(known) = self.images.get(&path) {
            return known.clone();
        }
        let bytes = self.archive.read(&path).ok().flatten();
        let url = bytes.map(|bytes| self.assets.insert(&path, bytes));
        self.images.insert(path, url.clone());
        url
    }

    fn embed(&mut self, name: &str, bytes: Vec<u8>) -> String {
        self.assets.insert(name, bytes)
    }

    fn link(&self, href: &str) -> Option<Link> {
        if scheme(href).is_some() {
            return safe_url(href).map(Link::Url);
        }
        let (file, fragment) = href.split_once('#').unwrap_or((href, ""));
        let path = if file.is_empty() {
            self.page.clone()
        } else {
            resolve(parent(&self.page), &percent_decode(file))?
        };
        if !self.chapters.contains(&path) {
            return None;
        }
        Some(Link::Internal(if fragment.is_empty() {
            path
        } else {
            format!("{path}#{}", percent_decode(fragment))
        }))
    }

    fn anchor(&self, id: &str) -> String {
        format!("{}#{id}", self.page)
    }
}

// ─── XHTML ───────────────────────────────────────────────────────

/// Parse XML with an HTML parser, which forgives everything XML parsers
/// reject and real books contain.
fn parse_xhtml(bytes: &[u8]) -> Html {
    let source = text::decode(bytes, xml::encoding(bytes).as_deref());
    Html::parse_document(&xml::expand_empty_tags(&source))
}

/// Element name without its namespace prefix.
fn local_name(element: ElementRef<'_>) -> &str {
    let name = element.value().name();
    name.rsplit_once(':').map_or(name, |(_, name)| name)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::super::archive::tests::zip_of;
    use super::*;

    const CONTAINER: &[u8] = br#"<?xml version="1.0"?><container><rootfiles>
        <rootfile full-path="OPS/book.opf" media-type="application/oebps-package+xml"/>
        </rootfiles></container>"#;

    fn book(opf: &str, files: &[(&str, &str)]) -> Vec<u8> {
        let mut entries: Vec<(&str, &[u8])> = vec![
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", CONTAINER),
            ("OPS/book.opf", opf.as_bytes()),
        ];
        entries.extend(files.iter().map(|(name, body)| (*name, body.as_bytes())));
        zip_of(&entries)
    }

    const PACKAGE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
        <package xmlns="http://www.idpf.org/2007/opf"><metadata>
        <dc:title>The "Book"</dc:title><dc:creator>A. One</dc:creator><dc:creator>B. Two</dc:creator>
        <dc:date>2001-02-03T00:00:00Z</dc:date><dc:language>en-GB</dc:language></metadata>
        <manifest>
        <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
        <item id="two" href="text/two.xhtml" media-type="application/xhtml+xml"/>
        <item id="one" href="text/one%201.xhtml" media-type="application/xhtml+xml"/>
        <item id="css" href="style.css" media-type="text/css"/>
        </manifest>
        <spine><itemref idref="nav"/><itemref idref="one"/><itemref idref="two"/></spine></package>"#;

    #[test]
    fn a_book_becomes_one_document() {
        let bytes = book(
            PACKAGE,
            &[
                (
                    "OPS/nav.xhtml",
                    r#"<html><body><nav epub:type="toc"><ol><li><a href="text/one%201.xhtml">First</a>
                    <ol><li><a href="text/one%201.xhtml#s">Section</a></li></ol></li>
                    <li><a href="text/two.xhtml">Second</a></li></ol></nav></body></html>"#,
                ),
                (
                    "OPS/text/one 1.xhtml",
                    r##"<?xml version="1.0"?><html><head><title/><link rel="stylesheet" href="../style.css"/></head>
                    <body><a id="top"/><p class="title">FIRST</p><p>See <a href="two.xhtml#x">there</a>,
                    <a href="two.xhtml">all</a>, <a href="gone.xhtml">gone</a>.</p>
                    <img src="../img/a.png" alt="A"/><img src="https://e.com/t.gif" alt="tracker"/>
                    <p id="s"><span class="i">Some</span> text<a epub:type="noteref" href="#n">1</a></p>
                    <aside epub:type="footnote" id="n"><p>Note one</p></aside></body></html>"##,
                ),
                (
                    "OPS/text/two.xhtml",
                    r##"<html><body><h2>Second</h2><p id="x">End<a epub:type="noteref" href="#n">*</a></p>
                    <aside epub:type="footnote" id="n">Note two</aside></body></html>"##,
                ),
                ("OPS/style.css", ".i { font-style: italic }"),
                ("OPS/img/a.png", "png bytes"),
            ],
        );

        let converted = convert(&bytes).expect("convert");

        assert_eq!(
            converted.body,
            "## First\n\nSee [there](#at-x), [all](#second), gone.\n\n![A](asset:OPS/img/a.png)\n\n## Section\n\n_Some_ text[^1]\n\n[^1]: Note one\n\n## Second\n\n<a id=\"at-x\"></a>End[^2]\n\n[^2]: Note two\n"
        );
        assert_eq!(
            converted
                .assets
                .get("asset:OPS/img/a.png")
                .map(AsRef::as_ref),
            Some(&b"png bytes"[..])
        );
        assert_eq!(converted.metadata.title.as_deref(), Some("The \"Book\""));
        assert_eq!(converted.metadata.author.as_deref(), Some("A. One, B. Two"));
        assert_eq!(converted.metadata.date.as_deref(), Some("2001-02-03"));
    }

    #[test]
    fn a_chapter_that_shares_its_page_with_the_contents_is_read() {
        let opf = r#"<package><manifest>
            <item id="a" href="a.html" media-type="application/xhtml+xml" properties="nav"/>
            <item id="b" href="b.html" media-type="application/xhtml+xml"/>
            <item id="c" href="c.html" media-type="application/xhtml+xml"/></manifest>
            <spine><itemref idref="a"/><itemref idref="c"/><itemref idref="b"/></spine>
            <guide><reference type="toc" href="a.html#toc"/><reference type="toc" href="c.html"/>
            </guide></package>"#;
        let links =
            r#"<ol><li><a href="a.html">One</a></li><li><a href="b.html">Two</a></li></ol>"#;
        let shared = format!(
            r#"<nav epub:type="toc" id="toc">{links}</nav><h1>One</h1><p>The first chapter.</p>"#
        );
        let bytes = book(
            opf,
            &[
                ("OPS/a.html", shared.as_str()),
                ("OPS/b.html", "<h1>Two</h1><p>The second.</p>"),
                ("OPS/c.html", &format!("<h2>Contents</h2>{links}")),
            ],
        );

        let converted = convert(&bytes).expect("convert");

        assert_eq!(
            converted.body,
            "# One\n\nThe first chapter.\n\n# Two\n\nThe second.\n"
        );
    }

    #[test]
    fn older_books_keep_their_contents_in_an_ncx() {
        let opf = r#"<package><manifest>
            <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
            <item id="a" href="a.html" media-type="application/xhtml+xml"/></manifest>
            <spine toc="ncx"><itemref idref="a"/></spine></package>"#;
        let ncx = r#"<?xml version="1.0"?><!DOCTYPE ncx PUBLIC "x" "y"><ncx><navMap>
            <navPoint id="1"><navLabel><text>Part</text></navLabel><content src="a.html"/>
            <navPoint id="2"><navLabel><text>Inner</text></navLabel><content src="a.html#i"/></navPoint>
            </navPoint></navMap></ncx>"#;
        let bytes = book(
            opf,
            &[
                ("OPS/toc.ncx", ncx),
                ("OPS/a.html", r#"<p>one</p><p id="i">two</p>"#),
            ],
        );

        let converted = convert(&bytes).expect("convert");

        assert_eq!(converted.body, "# Part\n\none\n\n## Inner\n\ntwo\n");
    }

    #[test]
    fn chapters_that_are_only_text_get_headings() {
        let opf = r#"<package><manifest>
            <item id="a" href="a.html" media-type="application/xhtml+xml"/>
            <item id="b" href="b.html" media-type="application/xhtml+xml"/></manifest>
            <spine><itemref idref="a"/><itemref idref="b"/></spine></package>"#;
        let bytes = book(
            opf,
            &[
                (
                    "OPS/a.html",
                    "<div>CHAPTER I</div><p>One.</p><div>Chapter 2.</div><p>Part of it.</p>",
                ),
                ("OPS/b.html", "<h1>End</h1><p>Chapter V</p>"),
            ],
        );

        let converted = convert(&bytes).expect("convert");

        assert_eq!(
            converted.body,
            "## CHAPTER I\n\nOne.\n\n## Chapter 2.\n\nPart of it.\n\n# End\n\nChapter V\n"
        );
    }

    #[test]
    fn covers_drawn_with_svg_are_shown() {
        let bytes = book(
            PACKAGE,
            &[
                (
                    "OPS/text/one 1.xhtml",
                    r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><svg xmlns="http://www.w3.org/2000/svg"
                    xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="../c.jpg"/></svg></body></html>"#,
                ),
                ("OPS/c.jpg", "jpg bytes"),
            ],
        );

        let converted = convert(&bytes).expect("convert");

        assert_eq!(converted.body, "![](asset:OPS/c.jpg)\n");
    }

    #[test]
    fn protected_books_say_so() {
        let locked = r#"<encryption><EncryptedData><EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/></EncryptedData></encryption>"#;
        let fonts = r#"<encryption><EncryptedData><EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/></EncryptedData></encryption>"#;
        let chapter = ("OPS/text/two.xhtml", "<p>text</p>");

        let err = convert(&book(
            PACKAGE,
            &[("META-INF/encryption.xml", locked), chapter],
        ))
        .expect_err("locked");
        assert!(err.message.contains("DRM"), "{}", err.message);
        assert!(
            convert(&book(
                PACKAGE,
                &[("META-INF/encryption.xml", fonts), chapter]
            ))
            .is_ok()
        );
    }

    #[test]
    fn damaged_books_report_what_is_wrong() {
        for bytes in [
            b"PK\x03\x04 not a zip".to_vec(),
            zip_of(&[("mimetype", b"application/epub+zip")]),
            zip_of(&[("META-INF/container.xml", CONTAINER)]),
            book("<package/>", &[]),
            book("not xml at all <<<>", &[]),
            book(PACKAGE, &[]),
        ] {
            let err = convert(&bytes).expect_err("damaged");
            assert_ne!(err.message, "");
        }
    }
}
