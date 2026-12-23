//! Reads Word documents.

mod assemble;
mod numbering;
mod styles;

use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node, ParsingOptions};

use super::archive::{Archive, parent, resolve};
use super::html::{flatten, safe_url};
use super::markup::{Align, Block, Inlines, Link, Piece, Run, Style, to_markdown};
use super::table::{Cell, build_table};
use super::{Assets, Converted, Malformed, Metadata, omml, text, xml};
use assemble::{Flat, assemble, promote_headings};
use numbering::{Number, Numbering};
use styles::{Look, ParagraphStyle, Role, Styles};

const FORMAT: &str = "a Word document";

/// Tables inside tables inside text boxes stop here.
const MAX_DEPTH: usize = 24;

/// Pictures at least this tall stand on their own. Smaller ones are icons that
/// belong in the line. In EMU, 914,400 to the inch.
const FIGURE_HEIGHT: u64 = 400_000;
/// Pictures smaller than this in both directions only push text around.
const SPACER_SIZE: u64 = 60_000;

/// Text is this big, in half points, when nothing says otherwise.
const DEFAULT_SIZE: u32 = 20;

pub fn convert(bytes: &[u8]) -> Result<Converted, Malformed> {
    let malformed = |message: String| Malformed {
        format: FORMAT,
        message,
    };
    let mut archive = Archive::open(bytes).map_err(malformed)?;
    let package = Relations::read(&mut archive, "");
    let main = package
        .target("officeDocument")
        .filter(|path| archive.contains(path))
        .unwrap_or_else(|| "word/document.xml".to_string());
    let source = part(&mut archive, &main)
        .map_err(malformed)?
        .ok_or_else(|| malformed("It has no document inside.".to_string()))?;
    let document = parse(&source).map_err(malformed)?;
    let body = child(document.root_element(), "body")
        .ok_or_else(|| malformed("It has no document inside.".to_string()))?;

    let relations = Relations::read(&mut archive, &main);
    let mut optional = |kind: &str, default: &str| {
        let path = relations
            .target(kind)
            .unwrap_or_else(|| resolve(parent(&main), default).unwrap_or_default());
        // Without its styles a document still has its text.
        part(&mut archive, &path)
            .ok()
            .flatten()
            .map(|xml| (path, xml))
    };
    let style_sheet = optional("styles", "styles.xml");
    let numbers = optional("numbering", "numbering.xml");
    let footnotes = optional("footnotes", "footnotes.xml");
    let endnotes = optional("endnotes", "endnotes.xml");

    let styles = Styles::read(style_sheet.as_ref().map(|(_, xml)| xml.as_str()));
    let numbering = Numbering::read(numbers.as_ref().map(|(_, xml)| xml.as_str()), &styles);
    let mut reader = Reader {
        archive: &mut archive,
        relations,
        styles,
        numbering,
        assets: Assets::default(),
        images: HashMap::new(),
        linked: linked_places(body),
        notes: Vec::new(),
        fields: Vec::new(),
        boxes: Vec::new(),
    };

    let mut flats = Vec::new();
    reader.blocks(body, &mut flats, 0);
    promote_headings(&mut flats);
    let mut blocks = assemble(flats);
    let notes = std::mem::take(&mut reader.notes);
    blocks.extend(reader.footnotes(&notes, NoteKind::Foot, footnotes.as_ref()));
    blocks.extend(reader.footnotes(&notes, NoteKind::End, endnotes.as_ref()));

    let assets = std::mem::take(&mut reader.assets);
    drop(reader);
    let mut metadata = package
        .target("core-properties")
        .and_then(|path| part(&mut archive, &path).ok().flatten())
        .map(|xml| properties(&xml))
        .unwrap_or_default();
    let heading = blocks.iter().find_map(|block| match block {
        Block::Heading { level: 1, content } => Some(content.plain()),
        _ => None,
    });
    metadata.title = heading.or(metadata.title);
    Ok(Converted {
        body: to_markdown(&blocks),
        metadata,
        assets,
    })
}

// ─── XML ─────────────────────────────────────────────────────────

/// XML takes many times its size once it is parsed.
const MAX_PART_BYTES: u64 = 64 * 1024 * 1024;

fn part(archive: &mut Archive<'_>, path: &str) -> Result<Option<String>, String> {
    let Some(bytes) = archive.read_up_to(MAX_PART_BYTES, path)? else {
        return Ok(None);
    };
    Ok(Some(text::decode(&bytes, xml::encoding(&bytes).as_deref())))
}

fn parse(source: &str) -> Result<Document<'_>, String> {
    if xml::too_deep(source) {
        return Err("Its contents are nested too deeply to be real.".to_string());
    }
    // Word never writes a DTD, and only a DTD can make a small file explode.
    let options = ParsingOptions {
        allow_dtd: false,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(source, options)
        .map_err(|err| format!("Its contents are damaged: {err}."))
}

/// Elements are told apart by name alone: strict and transitional documents
/// use different namespaces for the same thing.
pub fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|child| child.tag_name().name() == name)
}

pub fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attr| attr.name() == name)
        .map(|attr| attr.value())
}

/// The `val` of a child element, which is how settings are written.
pub fn val<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    attr(child(node, name)?, "val")
}

fn find<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.descendants()
        .find(|child| child.tag_name().name() == name)
}

/// Links from one part of the package to others.
#[derive(Debug, Default)]
struct Relations(HashMap<String, Relation>);

#[derive(Debug)]
struct Relation {
    kind: String,
    target: String,
    external: bool,
}

impl Relations {
    /// Relations of the part at `path`, or of the package when it is empty.
    fn read(archive: &mut Archive<'_>, path: &str) -> Self {
        let folder = parent(path);
        let name = path.rsplit('/').next().unwrap_or_default();
        let Some(source) = resolve(folder, &format!("_rels/{name}.rels"))
            .and_then(|path| part(archive, &path).ok().flatten())
        else {
            return Self::default();
        };
        let Ok(document) = parse(&source) else {
            return Self::default();
        };
        let relations = document
            .root_element()
            .children()
            .filter_map(|node| {
                let target = attr(node, "Target")?;
                let external = attr(node, "TargetMode") == Some("External");
                let relation = Relation {
                    kind: attr(node, "Type")?.rsplit('/').next()?.to_string(),
                    target: if external {
                        target.to_string()
                    } else {
                        resolve(folder, target)?
                    },
                    external,
                };
                Some((attr(node, "Id")?.to_string(), relation))
            })
            .collect();
        Self(relations)
    }

    fn target(&self, kind: &str) -> Option<String> {
        self.0
            .values()
            .find(|relation| relation.kind == kind && !relation.external)
            .map(|relation| relation.target.clone())
    }
}

fn properties(source: &str) -> Metadata {
    let Ok(document) = parse(source) else {
        return Metadata::default();
    };
    let words = |name: &str| {
        let text = child(document.root_element(), name)?.text()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    Metadata {
        title: words("title"),
        author: words("creator"),
        date: None,
        lang: words("language"),
    }
}

/// Names of the bookmarks something links to. Word leaves many others behind.
fn linked_places(body: Node<'_, '_>) -> HashSet<String> {
    let mut places = HashSet::new();
    for node in body.descendants() {
        let link = match node.tag_name().name() {
            "hyperlink" => attr(node, "anchor").map(|place| Link::Internal(place.to_string())),
            "instrText" => node.text().and_then(field_link),
            "fldSimple" => attr(node, "instr").and_then(field_link),
            _ => None,
        };
        if let Some(Link::Internal(place)) = link {
            places.insert(place);
        }
    }
    places
}

/// Where a field such as `HYPERLINK "https://…"` or `REF _Ref1 \h` leads.
fn field_link(instruction: &str) -> Option<Link> {
    let mut words = Vec::new();
    let mut rest = instruction.trim();
    while !rest.is_empty() {
        let (word, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        };
        words.push(word);
        rest = after.trim_start();
    }
    let (name, words) = words.split_first()?;
    match name.to_ascii_uppercase().as_str() {
        "HYPERLINK" => {
            let place = words
                .iter()
                .position(|word| *word == "\\l")
                .and_then(|idx| words.get(idx + 1));
            let url = words.first().filter(|word| !word.starts_with('\\'));
            match (url, place) {
                (Some(url), Some(place)) => safe_url(&format!("{url}#{place}")).map(Link::Url),
                (Some(url), None) => safe_url(url).map(Link::Url),
                (None, Some(place)) => Some(Link::Internal((*place).to_string())),
                (None, None) => None,
            }
        }
        "REF" | "PAGEREF" | "NOTEREF" => words
            .first()
            .map(|place| Link::Internal((*place).to_string())),
        _ => None,
    }
}

// ─── Reader ──────────────────────────────────────────────────────

struct Reader<'a, 'b> {
    archive: &'b mut Archive<'a>,
    relations: Relations,
    styles: Styles,
    numbering: Numbering,
    assets: Assets,
    /// URL of each picture read so far, or `None` when it was unusable.
    images: HashMap<String, Option<String>>,
    linked: HashSet<String>,
    /// Notes in the order they are mentioned. Their position is their number.
    notes: Vec<(NoteKind, String)>,
    fields: Vec<Field>,
    /// Text boxes met inside the current paragraph.
    boxes: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoteKind {
    Foot,
    End,
}

/// A field whose result follows its instruction, both spread over runs.
#[derive(Debug, Default)]
struct Field {
    instruction: String,
    shows: bool,
    link: Option<Link>,
}

/// A paragraph while its runs are read.
#[derive(Default)]
struct Line {
    parts: Vec<Part>,
    content: Inlines,
    /// The text as typed, in case the paragraph is a line of code.
    typed: String,
    visible: usize,
    code: usize,
    contents_links: usize,
    /// Characters set in each font size.
    sizes: HashMap<u32, usize>,
    anchors: Vec<String>,
}

enum Part {
    Line(Inlines),
    Block(Block),
}

impl Line {
    fn text(&mut self, text: &str, look: &Look, link: Option<&Link>) {
        // Word ticks its boxes with a cross, which hardly any font has.
        let text = text.replace('☒', "☑");
        let visible = text.chars().filter(|ch| !ch.is_whitespace()).count();
        self.typed.push_str(&text);
        self.visible += visible;
        let size = look.size.unwrap_or(DEFAULT_SIZE);
        *self.sizes.entry(size).or_default() += visible;
        if matches!(link, Some(Link::Internal(place)) if place.starts_with("_Toc")) {
            self.contents_links += visible;
        }
        let mut style = look.style();
        if link.is_some() {
            style.underline = false;
        }
        if look.mono == Some(true) {
            self.code += visible;
            if let Some(last) = self.content.0.last_mut()
                && last.style == style
                && last.link.as_ref() == link
                && let Piece::Code(code) = &mut last.piece
            {
                code.push_str(&text);
                return;
            }
            let piece = Piece::Code(text);
            self.content.push(piece, style, link.cloned());
        } else {
            let piece = Piece::Text(text);
            self.content.push(piece, style, link.cloned());
        }
    }

    fn line_break(&mut self) {
        self.typed.push('\n');
        self.content.push(Piece::Break, Style::default(), None);
    }

    fn block(&mut self, block: Block) {
        let line = std::mem::take(&mut self.content);
        self.parts.push(Part::Line(trim_code(line)));
        self.parts.push(Part::Block(block));
    }

    fn is_code(&self) -> bool {
        self.visible > 0 && self.code == self.visible && self.parts.is_empty()
    }

    /// Whether this is a line of the table of contents: a link to a heading, or
    /// a heading's text and the page it's on.
    fn is_contents_entry(&self, role: Option<Role>) -> bool {
        let last = self.typed.split_whitespace().last().unwrap_or_default();
        let is_page = !last.is_empty()
            && (last.chars().all(|ch| ch.is_ascii_digit())
                || last
                    .chars()
                    .all(|ch| "ivxlc".contains(ch.to_ascii_lowercase())));
        self.visible > 0
            && (self.contents_links == self.visible || role == Some(Role::Contents) && is_page)
    }

    /// The size most of the paragraph is set in.
    fn size(&self) -> u32 {
        self.sizes
            .iter()
            .max_by_key(|(size, count)| (**count, **size))
            .map_or(DEFAULT_SIZE, |(size, _)| *size)
    }

    fn finish(self) -> Vec<Part> {
        let mut parts = self.parts;
        parts.push(Part::Line(trim_code(self.content)));
        parts.retain(|part| !matches!(part, Part::Line(line) if line.is_blank()));
        parts
    }
}

impl Reader<'_, '_> {
    fn blocks(&mut self, node: Node<'_, '_>, out: &mut Vec<Flat>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for node in node.children() {
            match node.tag_name().name() {
                "p" => self.paragraph(node, out, depth),
                "tbl" => self.table(node, out, depth),
                "sdt" if is_contents(node) => drop_contents_label(out),
                "sdt" => {
                    if let Some(content) = child(node, "sdtContent") {
                        self.blocks(content, out, depth + 1);
                    }
                }
                "ins" | "moveTo" | "customXml" | "smartTag" => self.blocks(node, out, depth + 1),
                "AlternateContent" => {
                    if let Some(choice) = child(node, "Choice").or_else(|| child(node, "Fallback"))
                    {
                        self.blocks(choice, out, depth + 1);
                    }
                }
                "bookmarkStart" => out.extend(self.anchor(node).map(Flat::Anchor)),
                _ => {}
            }
        }
    }

    /// Blocks inside a cell, a note, or a text box.
    fn nested(&mut self, node: Node<'_, '_>, depth: usize) -> Vec<Block> {
        let fields = std::mem::take(&mut self.fields);
        let boxes = std::mem::take(&mut self.boxes);
        let mut flats = Vec::new();
        self.blocks(node, &mut flats, depth + 1);
        self.fields = fields;
        self.boxes = boxes;
        assemble(flats)
    }

    fn anchor(&self, bookmark: Node<'_, '_>) -> Option<String> {
        let name = attr(bookmark, "name")?;
        self.linked.contains(name).then(|| name.to_string())
    }

    fn paragraph(&mut self, node: Node<'_, '_>, out: &mut Vec<Flat>, depth: usize) {
        let settings = child(node, "pPr");
        let style = self
            .styles
            .paragraph(settings.and_then(|settings| val(settings, "pStyle")));
        // A field left open would swallow the rest of the document.
        self.fields.clear();
        let mut line = Line::default();
        self.inline(node, &style.look, None, &mut line, depth);
        let boxes = std::mem::take(&mut self.boxes);
        if line.is_contents_entry(style.role) {
            drop_contents_label(out);
            return;
        }
        out.extend(line.anchors.drain(..).map(Flat::Anchor));

        let outline = settings
            .and_then(|settings| val(settings, "outlineLvl"))
            .and_then(|level| level.parse::<u8>().ok())
            .filter(|level| *level < 9)
            .map(|level| Role::Heading(level + 1));
        let role = outline.or(style.role);
        let indent = settings
            .and_then(|settings| child(settings, "ind"))
            .and_then(styles::indent);
        let is_blank = line.visible == 0 && line.parts.is_empty() && line.content.is_blank();
        let list = list_of(settings, &style).filter(|_| !is_blank);
        let number = list
            .as_ref()
            .and_then(|(id, level)| self.numbering.next(id, *level));
        let indent = indent
            .or_else(|| {
                let (id, level) = list.as_ref()?;
                self.numbering.indent(id, *level)
            })
            .or(style.indent)
            .unwrap_or(0);

        if is_blank {
            if let Some(settings) = settings {
                out.extend(self.empty_paragraph(settings, &style));
            }
            out.extend(boxes.into_iter().map(Flat::Block));
            return;
        }

        let is_code = line.is_code() || role == Some(Role::Code) && line.parts.is_empty();
        let is_heading = matches!(
            role,
            Some(Role::Heading(_) | Role::Title | Role::ContentsTitle)
        );
        if is_code && number.is_none() && !is_heading {
            out.push(Flat::Code(std::mem::take(&mut line.typed)));
            out.extend(boxes.into_iter().map(Flat::Block));
            return;
        }

        let size = line.size();
        let ticked = tick_box(&mut line.content).filter(|_| !is_heading);
        let number = match ticked {
            Some(_) => Some(Number {
                checked: ticked,
                ..number.unwrap_or_default()
            }),
            None => number,
        };
        let mut parts = line.finish().into_iter().peekable();
        if is_heading
            && let Some(Part::Line(content)) = parts.next_if(|part| matches!(part, Part::Line(_)))
        {
            out.push(heading(content, role, number.as_ref()));
        } else if let Some(number) = number {
            let mut blocks: Vec<Block> = parts.by_ref().map(Part::into_block).collect();
            blocks.extend(boxes);
            out.push(Flat::Item {
                number,
                indent,
                size,
                blocks,
            });
            return;
        }
        for part in parts {
            out.push(match part {
                Part::Line(content) if role == Some(Role::Quote) => {
                    Flat::Quote(Block::Paragraph(content))
                }
                Part::Line(content) => Flat::Paragraph {
                    content,
                    indent,
                    size,
                },
                Part::Block(block) => Flat::Figure { block, indent },
            });
        }
        out.extend(boxes.into_iter().map(Flat::Block));
    }

    /// A paragraph without text can still be a rule, or an empty line of code.
    fn empty_paragraph(&self, settings: Node<'_, '_>, style: &ParagraphStyle) -> Option<Flat> {
        let borders = child(settings, "pBdr");
        let is_ruled = borders.is_some_and(|borders| {
            ["top", "bottom", "between"]
                .iter()
                .any(|side| val(borders, side).is_some_and(|line| !matches!(line, "nil" | "none")))
        });
        if is_ruled {
            return Some(Flat::Block(Block::Rule));
        }
        let is_code = child(settings, "rPr")
            .is_some_and(|run| self.styles.run(run, &style.look).mono == Some(true));
        (is_code || style.role == Some(Role::Code)).then(|| Flat::Code(String::new()))
    }

    // ─── Runs ────────────────────────────────────────────────────

    fn inline(
        &mut self,
        node: Node<'_, '_>,
        look: &Look,
        href: Option<&Link>,
        line: &mut Line,
        depth: usize,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        for node in node.children() {
            match node.tag_name().name() {
                "r" => self.run(node, look, href, line, depth),
                "hyperlink" => {
                    let place = attr(node, "anchor");
                    let url = attr(node, "id")
                        .and_then(|id| self.relations.0.get(id))
                        .filter(|relation| relation.external)
                        .map(|relation| match place {
                            Some(place) => format!("{}#{place}", relation.target),
                            None => relation.target.clone(),
                        });
                    let target = match url {
                        Some(url) => safe_url(&url).map(Link::Url),
                        None => place.map(|place| Link::Internal(place.to_string())),
                    };
                    self.inline(node, look, target.as_ref().or(href), line, depth + 1);
                }
                "fldSimple" => {
                    let target = attr(node, "instr").and_then(field_link);
                    self.inline(node, look, target.as_ref().or(href), line, depth + 1);
                }
                "ins" | "moveTo" | "smartTag" | "customXml" | "dir" | "bdo" | "sdtContent" => {
                    self.inline(node, look, href, line, depth + 1);
                }
                "sdt" => {
                    if let Some(content) = child(node, "sdtContent") {
                        self.inline(content, look, href, line, depth + 1);
                    }
                }
                "AlternateContent" => self.alternatives(node, look, href, line, depth),
                "bookmarkStart" => line.anchors.extend(self.anchor(node)),
                "oMath" => {
                    let formula = Piece::Math(omml::to_latex(node));
                    line.content.push(formula, Style::default(), None);
                }
                "oMathPara" => {
                    for formula in node
                        .children()
                        .filter(|node| node.tag_name().name() == "oMath")
                    {
                        line.block(Block::Math(omml::to_latex(formula)));
                    }
                }
                _ => {}
            }
        }
    }

    /// The newest version of something written for several versions of Word.
    fn alternatives(
        &mut self,
        node: Node<'_, '_>,
        look: &Look,
        href: Option<&Link>,
        line: &mut Line,
        depth: usize,
    ) {
        for name in ["Choice", "Fallback"] {
            let before = (line.parts.len(), line.content.0.len(), self.boxes.len());
            if let Some(version) = child(node, name) {
                self.inline(version, look, href, line, depth + 1);
                self.run(version, look, href, line, depth + 1);
            }
            if before != (line.parts.len(), line.content.0.len(), self.boxes.len()) {
                return;
            }
        }
    }

    fn run(
        &mut self,
        node: Node<'_, '_>,
        look: &Look,
        href: Option<&Link>,
        line: &mut Line,
        depth: usize,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        let look = child(node, "rPr").map_or(*look, |settings| self.styles.run(settings, look));
        if look.hidden == Some(true) {
            return;
        }
        for node in node.children() {
            let name = node.tag_name().name();
            match name {
                "fldChar" => {
                    match attr(node, "fldCharType") {
                        Some("begin") => self.fields.push(Field::default()),
                        Some("separate") => {
                            if let Some(field) = self.fields.last_mut() {
                                field.shows = true;
                                field.link = field_link(&field.instruction);
                            }
                        }
                        Some("end") => {
                            self.fields.pop();
                        }
                        _ => {}
                    }
                    continue;
                }
                "instrText" => {
                    if let (Some(field), Some(text)) = (self.fields.last_mut(), node.text()) {
                        field.instruction.push_str(text);
                    }
                    continue;
                }
                _ => {}
            }
            if self.fields.iter().any(|field| !field.shows) {
                continue;
            }
            let target = self
                .fields
                .iter()
                .rev()
                .find_map(|field| field.link.clone());
            let href = href.or(target.as_ref());
            match name {
                "t" => line.text(node.text().unwrap_or_default(), &look, href),
                "tab" | "ptab" => line.text("\t", &look, href),
                "noBreakHyphen" => line.text("\u{2011}", &look, href),
                "sym" => line.text(&styles::symbol(node), &look, href),
                "cr" => line.line_break(),
                "br" if !matches!(attr(node, "type"), Some("page" | "column")) => {
                    line.line_break();
                }
                "footnoteReference" => self.note(node, NoteKind::Foot, line),
                "endnoteReference" => self.note(node, NoteKind::End, line),
                "drawing" => self.drawing(node, href, line, depth),
                "pict" | "object" => self.old_drawing(node, href, line, depth),
                "AlternateContent" => self.alternatives(node, &look, href, line, depth),
                "ruby" => {
                    for (part, open, close) in [("rubyBase", "", ""), ("rt", "(", ")")] {
                        if let Some(part) = child(node, part) {
                            line.text(open, &look, href);
                            self.inline(part, &look, href, line, depth + 1);
                            line.text(close, &look, href);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn note(&mut self, node: Node<'_, '_>, kind: NoteKind, line: &mut Line) {
        let Some(id) = attr(node, "id") else {
            return;
        };
        let known = self
            .notes
            .iter()
            .position(|(other, name)| *other == kind && name == id);
        let place = known.unwrap_or_else(|| {
            self.notes.push((kind, id.to_string()));
            self.notes.len() - 1
        });
        let name = (place + 1).to_string();
        line.content
            .push(Piece::Footnote(name), Style::default(), None);
    }

    /// The notes that were mentioned, from the part that holds them.
    fn footnotes(
        &mut self,
        notes: &[(NoteKind, String)],
        kind: NoteKind,
        part: Option<&(String, String)>,
    ) -> Vec<Block> {
        let Some((path, source)) = part else {
            return Vec::new();
        };
        let Ok(document) = parse(source) else {
            return Vec::new();
        };
        self.relations = Relations::read(self.archive, path);
        let mut out = Vec::new();
        for (place, (_, id)) in notes
            .iter()
            .enumerate()
            .filter(|(_, (other, _))| *other == kind)
        {
            let note = document
                .root_element()
                .children()
                .find(|note| note.is_element() && attr(*note, "id") == Some(id));
            if let Some(note) = note {
                out.push(Block::Footnote {
                    name: (place + 1).to_string(),
                    blocks: self.nested(note, 0),
                });
            }
        }
        out
    }

    // ─── Pictures ────────────────────────────────────────────────

    fn drawing(&mut self, node: Node<'_, '_>, href: Option<&Link>, line: &mut Line, depth: usize) {
        let about = find(node, "docPr");
        let alt = about
            .and_then(|about| attr(about, "descr").or(attr(about, "title")))
            .unwrap_or_default();
        let extent = |name| {
            find(node, "extent")
                .and_then(|extent| attr(extent, name)?.parse::<u64>().ok())
                .unwrap_or(FIGURE_HEIGHT)
        };
        let (width, height) = (extent("cx"), extent("cy"));
        if width < SPACER_SIZE && height < SPACER_SIZE {
            return;
        }
        for picture in node
            .descendants()
            .filter(|child| child.tag_name().name() == "blip")
        {
            if let Some(src) = attr(picture, "embed").and_then(|id| self.image(id)) {
                place_picture(alt, src, height >= FIGURE_HEIGHT, href, line);
            }
        }
        // Saying that something is missing beats leaving it out silently.
        for (data, what) in [("chart", "Chart"), ("relIds", "Diagram")] {
            if find(node, data).is_some() {
                let label = match alt {
                    "" => format!("[{what}]"),
                    alt => format!("[{what}: {alt}]"),
                };
                let mut content = Inlines::text(label);
                for run in &mut content.0 {
                    run.style.italic = true;
                }
                line.block(Block::Paragraph(content));
            }
        }
        self.text_boxes(node, depth);
    }

    /// Pictures from before 2007, which newer files still use for some things.
    fn old_drawing(
        &mut self,
        node: Node<'_, '_>,
        href: Option<&Link>,
        line: &mut Line,
        depth: usize,
    ) {
        for shape in node.descendants() {
            match shape.tag_name().name() {
                "imagedata" => {
                    if let Some(src) = attr(shape, "id").and_then(|id| self.image(id)) {
                        let alt = shape
                            .parent()
                            .and_then(|shape| attr(shape, "alt"))
                            .unwrap_or_default();
                        place_picture(alt, src, true, href, line);
                    }
                }
                "rect" if attr(shape, "hr").is_some() => line.block(Block::Rule),
                _ => {}
            }
        }
        self.text_boxes(node, depth);
    }

    fn text_boxes(&mut self, node: Node<'_, '_>, depth: usize) {
        let is_box = |node: &Node<'_, '_>| node.tag_name().name() == "txbxContent";
        for content in node.descendants().filter(is_box) {
            let outermost = content
                .ancestors()
                .skip(1)
                .take_while(|around| *around != node)
                .all(|around| !is_box(&around));
            if outermost {
                let blocks = self.nested(content, depth + 1);
                if !blocks.is_empty() {
                    self.boxes.push(Block::Quote(blocks));
                }
            }
        }
    }

    fn image(&mut self, id: &str) -> Option<String> {
        let relation = self.relations.0.get(id)?;
        if relation.external {
            return None;
        }
        let path = relation.target.clone();
        if let Some(known) = self.images.get(&path) {
            return known.clone();
        }
        let bytes = self.archive.read(&path).ok().flatten();
        let name = path.rsplit('/').next().unwrap_or_default();
        let url = bytes.map(|bytes| self.assets.insert(name, bytes));
        self.images.insert(path, url.clone());
        url
    }

    // ─── Tables ──────────────────────────────────────────────────

    fn table(&mut self, node: Node<'_, '_>, out: &mut Vec<Flat>, depth: usize) {
        let mut rows = Vec::new();
        collect(node, "tr", &mut rows);
        // A row whose insertion was undone is marked, not removed.
        rows.retain(|row| child(*row, "trPr").is_none_or(|row| child(row, "del").is_none()));
        let cells: Vec<Vec<Node<'_, '_>>> = rows
            .iter()
            .map(|row| {
                let mut cells = Vec::new();
                collect(*row, "tc", &mut cells);
                cells
            })
            .collect();
        let headings = header_rows(&rows, &cells);

        // A box drawn around text is a table with one cell.
        if let [row] = cells.as_slice()
            && let [cell] = row.as_slice()
        {
            let blocks = self.nested(*cell, depth);
            match blocks.as_slice() {
                [] => {}
                [Block::Code { .. } | Block::Image { .. }] => {
                    out.extend(blocks.into_iter().map(Flat::Block));
                }
                _ => out.push(Flat::Block(Block::Quote(blocks))),
            }
            return;
        }

        let mut table = Vec::with_capacity(rows.len());
        for (idx, row) in cells.iter().enumerate() {
            let mut line = Vec::with_capacity(row.len());
            for cell in row {
                let settings = child(*cell, "tcPr");
                let continued = settings
                    .and_then(|settings| child(settings, "vMerge"))
                    .is_some_and(|merge| attr(merge, "val") != Some("restart"));
                let mut content = Inlines::default();
                if !continued {
                    content = flatten(&self.nested(*cell, depth));
                }
                if idx < headings {
                    for run in &mut content.0 {
                        run.style.bold = false;
                    }
                }
                line.push(Cell {
                    content,
                    align: alignment(*cell),
                    columns: settings
                        .and_then(|settings| val(settings, "gridSpan")?.parse().ok())
                        .unwrap_or(1),
                    rows: 1,
                });
            }
            table.push(line);
        }
        out.extend(build_table(table, headings).map(Flat::Block));
    }
}

impl Part {
    fn into_block(self) -> Block {
        match self {
            Self::Line(content) => Block::Paragraph(content),
            Self::Block(block) => block,
        }
    }
}

/// Move spaces at the edges of code out into the text. Word users select a
/// word with the space after it.
fn trim_code(line: Inlines) -> Inlines {
    let mut out = Inlines::default();
    for run in line.0 {
        let Piece::Code(code) = &run.piece else {
            out.0.push(run);
            continue;
        };
        let space = |edge: bool| edge.then(|| Piece::Text(" ".to_string()));
        for piece in [
            space(code.starts_with(char::is_whitespace)),
            Some(Piece::Code(code.trim().to_string())),
            space(code.ends_with(char::is_whitespace)),
        ]
        .into_iter()
        .flatten()
        {
            out.push(piece, run.style, run.link.clone());
        }
    }
    out
}

fn heading(content: Inlines, role: Option<Role>, number: Option<&Number>) -> Flat {
    let mut line = Inlines::default();
    if let Some(label) = number.and_then(|number| number.label.as_deref()) {
        let label = Piece::Text(format!("{label} "));
        line.push(label, Style::default(), None);
    }
    line.0.extend(content.0.into_iter().map(|mut run| {
        run.style.bold = false;
        run
    }));
    match role {
        Some(Role::Heading(level)) => Flat::Heading(level, line),
        Some(Role::ContentsTitle) => Flat::ContentsTitle(line),
        _ => Flat::Title(line),
    }
}

/// Take the box off a line that starts with one and holds no other.
fn tick_box(line: &mut Inlines) -> Option<bool> {
    let boxes = |text: &str| text.matches(['☐', '☑']).count();
    let count: usize = line
        .0
        .iter()
        .map(|run| match &run.piece {
            Piece::Text(text) => boxes(text),
            _ => 0,
        })
        .sum();
    let has_label = line.plain().chars().any(char::is_alphanumeric);
    let Some(Run {
        piece: Piece::Text(first),
        ..
    }) = line.0.iter_mut().find(|run| !run.is_blank())
    else {
        return None;
    };
    let rest = first.trim_start();
    let checked = match rest.chars().next() {
        Some('☑') => true,
        Some('☐') => false,
        _ => return None,
    };
    if count > 1 || !has_label {
        return None;
    }
    *first = rest.trim_start_matches(['☐', '☑']).to_string();
    Some(checked)
}

fn place_picture(alt: &str, src: String, alone: bool, href: Option<&Link>, line: &mut Line) {
    let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
    if alone {
        line.block(Block::Image { alt, src });
    } else {
        let picture = Piece::Image { alt, src };
        line.content.push(picture, Style::default(), href.cloned());
    }
}

/// Whether a content control holds the table of contents, which both renderers
/// build from the headings.
fn is_contents(node: Node<'_, '_>) -> bool {
    child(node, "sdtPr")
        .and_then(|settings| child(settings, "docPartObj"))
        .and_then(|part| val(part, "docPartGallery"))
        .is_some_and(|gallery| gallery == "Table of Contents")
}

/// The list a paragraph is in, and how deep.
fn list_of(settings: Option<Node<'_, '_>>, style: &ParagraphStyle) -> Option<(String, usize)> {
    let (id, level) = settings
        .and_then(|settings| child(settings, "numPr"))
        .map(|number| {
            let level = val(number, "ilvl").and_then(|level| level.parse().ok());
            (val(number, "numId").map(str::to_string), level)
        })
        .or_else(|| style.number.clone())?;
    Some((id?, level.unwrap_or(0)))
}

/// Remove the line that introduced a table of contents left out.
fn drop_contents_label(out: &mut Vec<Flat>) {
    let Some(last) = out
        .iter()
        .rposition(|flat| !matches!(flat, Flat::Anchor(_)))
    else {
        return;
    };
    let is_label = match &out[last] {
        Flat::ContentsTitle(_) => true,
        Flat::Heading(_, content) | Flat::Title(content) | Flat::Paragraph { content, .. } => {
            matches!(
                content.plain().to_lowercase().trim_end_matches(':'),
                "contents" | "table of contents"
            )
        }
        _ => false,
    };
    if is_label {
        out.remove(last);
    }
}

/// Children with a name, looking through the wrappers revisions and content
/// controls put around them.
fn collect<'a, 'i>(node: Node<'a, 'i>, name: &str, out: &mut Vec<Node<'a, 'i>>) {
    for child in node.children() {
        match child.tag_name().name() {
            found if found == name => out.push(child),
            "sdt" | "sdtContent" | "ins" | "moveTo" | "customXml" => collect(child, name, out),
            _ => {}
        }
    }
}

fn alignment(cell: Node<'_, '_>) -> Align {
    let first = child(cell, "p").and_then(|paragraph| child(paragraph, "pPr"));
    match first.and_then(|settings| val(settings, "jc")) {
        Some("center") => Align::Center,
        Some("right" | "end") => Align::Right,
        _ => Align::None,
    }
}

/// How many rows at the top are headings.
///
/// Word can mark them, but few people do so, and Google Docs marks every row.
/// Looking different from the rows below says more.
fn header_rows(rows: &[Node<'_, '_>], cells: &[Vec<Node<'_, '_>>]) -> usize {
    let marked = rows
        .iter()
        .take_while(|row| {
            child(**row, "trPr")
                .and_then(|settings| child(settings, "tblHeader"))
                .is_some_and(|mark| !matches!(attr(mark, "val"), Some("0" | "false" | "off")))
        })
        .count();
    if marked > 0 && marked < rows.len() {
        return marked;
    }
    let bold = |row: &Vec<Node<'_, '_>>| {
        let mut runs = row
            .iter()
            .flat_map(Node::descendants)
            .filter(|node| node.tag_name().name() == "r")
            .filter(|run| {
                child(*run, "t").is_some_and(|text| !text.text().unwrap_or("").trim().is_empty())
            })
            .peekable();
        runs.peek().is_some()
            && runs.all(|run| {
                child(run, "rPr").and_then(|settings| styles::toggle(settings, "b")) == Some(true)
            })
    };
    let fill = |row: &Vec<Node<'_, '_>>| {
        row.first()
            .and_then(|cell| child(child(*cell, "tcPr")?, "shd"))
            .and_then(|shade| attr(shade, "fill"))
            .filter(|fill| !matches!(*fill, "auto" | "ffffff" | "FFFFFF"))
            .map(str::to_string)
    };
    match cells {
        [first, second, ..] => {
            let stands_out = bold(first) && !bold(second)
                || fill(first).is_some() && fill(first) != fill(second);
            usize::from(stands_out)
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests;
